//! Reconnect or disconnect paired Bluetooth audio through the adapter's KS filter, not pairing
//! or radio resets. A successful GET only acknowledges a request; endpoint notifications confirm
//! the state change.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{Error, IUnknown, RuntimeType, GUID, HSTRING, PCWSTR};
use windows::Devices::Bluetooth::Rfcomm::RfcommDeviceServicesResult;
use windows::Devices::Bluetooth::{
    BluetoothCacheMode, BluetoothConnectionStatus, BluetoothDevice, BluetoothError,
};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_ContainerId;
use windows::Win32::Foundation::{E_ABORT, E_FAIL, E_NOTIMPL};
use windows::Win32::Media::Audio::{
    IDeviceTopology, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_UNPLUGGED,
};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, KSPROPSETID_BtAudio, KSIDENTIFIER, KSIDENTIFIER_0, KSIDENTIFIER_0_0,
    KSPROPERTY_ONESHOT_DISCONNECT, KSPROPERTY_ONESHOT_RECONNECT, KSPROPERTY_TYPE_BASICSUPPORT,
    KSPROPERTY_TYPE_GET,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToGUID};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows_future::{AsyncStatus, IAsyncOperation};

use crate::reconnect::LinkProbe;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Reconnect,
    Disconnect,
}

impl Action {
    fn id(self) -> u32 {
        match self {
            Action::Reconnect => KSPROPERTY_ONESHOT_RECONNECT.0 as u32,
            Action::Disconnect => KSPROPERTY_ONESHOT_DISCONNECT.0 as u32,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Action::Reconnect => "reconnect",
            Action::Disconnect => "disconnect",
        }
    }
}

fn property(action: Action, flags: u32) -> KSIDENTIFIER {
    KSIDENTIFIER {
        Anonymous: KSIDENTIFIER_0 {
            Anonymous: KSIDENTIFIER_0_0 {
                Set: KSPROPSETID_BtAudio,
                Id: action.id(),
                Flags: flags,
            },
        },
    }
}

fn control(
    enumerator: &IMMDeviceEnumerator,
    endpoint: &IMMDevice,
) -> windows::core::Result<IKsControl> {
    unsafe {
        let topology: IDeviceTopology = endpoint.Activate(CLSCTX_ALL, None)?;
        let connector = topology.GetConnector(0)?;
        let id = connector.GetDeviceIdConnectedTo()?;
        let adapter = enumerator.GetDevice(PCWSTR(id.0));
        CoTaskMemFree(Some(id.0.cast::<c_void>()));
        adapter?.Activate(CLSCTX_ALL, None)
    }
}

fn supports(control: &IKsControl, action: Action) -> windows::core::Result<bool> {
    let mut access = 0u32;
    let mut returned = 0;
    unsafe {
        control.KsProperty(
            &property(action, KSPROPERTY_TYPE_BASICSUPPORT),
            size_of::<KSIDENTIFIER>() as u32,
            (&mut access as *mut u32).cast(),
            size_of::<u32>() as u32,
            &mut returned,
        )?;
    }
    Ok(returned >= size_of::<u32>() as u32 && access & KSPROPERTY_TYPE_GET != 0)
}

/// A capability query only: never issues the reconnect GET while enumerating devices.
pub fn can_reconnect(enumerator: &IMMDeviceEnumerator, endpoint: &IMMDevice) -> bool {
    control(enumerator, endpoint)
        .and_then(|c| supports(&c, Action::Reconnect))
        .unwrap_or(false)
}

pub type Completion = Receiver<Result<(), String>>;

/// COM interfaces are opened and released on the worker thread. Drivers cannot block the UI.
pub fn start(id: String, action: Action) -> Result<Completion, String> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name(format!("bluetooth-{}", action.name()))
        .spawn(move || {
            let result = request(&id, action);
            // The app can cancel/exit without waiting for a third-party driver.
            let _ = tx.send(result);
        })
        .map_err(|e| format!("Could not start Bluetooth {}: {e}", action.name()))?;
    Ok(rx)
}

fn with_endpoint(
    id: &str,
    f: impl FnOnce(&IMMDeviceEnumerator, &IMMDevice) -> windows::core::Result<()>,
) -> windows::core::Result<()> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { RoUninitialize() };
        }
    }
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let _apartment = Apartment;
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL)? };
    let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
    let endpoint = unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr()))? };
    f(&enumerator, &endpoint)
}

fn request(id: &str, action: Action) -> Result<(), String> {
    with_endpoint(id, |enumerator, endpoint| unsafe {
        let control = control(enumerator, endpoint)?;
        if !supports(&control, action)? {
            return Err(Error::new(
                E_NOTIMPL,
                format!(
                    "This audio driver does not support Bluetooth {}",
                    action.name()
                ),
            ));
        }
        let mut returned = 0;
        control.KsProperty(
            &property(action, KSPROPERTY_TYPE_GET),
            size_of::<KSIDENTIFIER>() as u32,
            null_mut(),
            0,
            &mut returned,
        )
    })
    .map_err(|e| format!("Bluetooth {} request failed: {e}", action.name()))
}

const LINK_CHECK: Duration = Duration::from_millis(50);
const DISCOVERY_PAUSE: Duration = Duration::from_millis(400);
const MAX_QUERIES: u32 = 3;

fn wait_for_lookup<T: RuntimeType + 'static>(
    op: IAsyncOperation<T>,
    probe: &LinkProbe,
) -> windows::core::Result<T> {
    while op.Status()? == AsyncStatus::Started {
        if !probe.pending(Instant::now()) {
            op.Cancel()?;
            return Err(Error::from_hresult(E_ABORT));
        }
        thread::sleep(LINK_CHECK);
    }
    op.GetResults()
}

/// Match the endpoint to exactly one paired Classic Bluetooth device, never by friendly name.
fn paired_device(
    endpoint: &IMMDevice,
    probe: &LinkProbe,
) -> windows::core::Result<BluetoothDevice> {
    let container = unsafe {
        let store = endpoint.OpenPropertyStore(STGM_READ)?;
        let mut value = store.GetValue(&PKEY_Device_ContainerId)?;
        let guid = PropVariantToGUID(&value);
        PropVariantClear(&mut value)?;
        guid?
    };
    if container == GUID::zeroed() {
        return Err(Error::new(E_FAIL, "Missing audio device container ID"));
    }
    let paired = BluetoothDevice::GetDeviceSelectorFromPairingState(true)?;
    let filter = HSTRING::from(format!(
        r#"({paired}) AND System.Devices.Aep.ContainerId:="{{{container:?}}}" AND System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True"#
    ));
    let matches = wait_for_lookup(DeviceInformation::FindAllAsyncAqsFilter(&filter)?, probe)?;
    if matches.Size()? != 1 {
        return Err(Error::new(E_FAIL, "No unique paired Bluetooth device"));
    }
    let device = wait_for_lookup(
        BluetoothDevice::FromIdAsync(&matches.GetAt(0)?.Id()?)?,
        probe,
    )?;
    if !device.DeviceInformation()?.Pairing()?.IsPaired()? {
        return Err(Error::new(E_FAIL, "Bluetooth device is no longer paired"));
    }
    Ok(device)
}

/// Discovery can briefly bring up a link before the query completes. Conversely the
/// query can report success with no link. Retry audio only on the actual link signal.
fn watch_link(
    endpoint: &IMMDevice,
    probe: &LinkProbe,
    notify: impl Fn(),
) -> windows::core::Result<()> {
    let device = paired_device(endpoint, probe)?;
    let mut query: Option<IAsyncOperation<RfcommDeviceServicesResult>> = None;
    let mut next_query = Instant::now();
    let mut attempts = 0;
    let mut notified = false;
    while probe.pending(Instant::now()) {
        let connected = device.ConnectionStatus()? == BluetoothConnectionStatus::Connected;
        if connected && !notified {
            notified = true;
            if probe.signal() {
                notify();
            }
        }
        if let Some(op) = &query {
            if op.Status()? != AsyncStatus::Started {
                let error = op.GetResults()?.Error()?;
                crate::trace!(
                    "Bluetooth service query {attempts}: {error:?}, connected={connected}"
                );
                if !matches!(
                    error,
                    BluetoothError::Success | BluetoothError::DeviceNotConnected
                ) {
                    return Err(Error::new(
                        E_FAIL,
                        format!("Bluetooth discovery: {error:?}"),
                    ));
                }
                query = None;
                next_query = Instant::now() + DISCOVERY_PAUSE;
            }
        }
        if !connected && query.is_none() && Instant::now() >= next_query {
            if attempts == MAX_QUERIES
                || unsafe { endpoint.GetState()? } != DEVICE_STATE_UNPLUGGED
                || !probe.pending(Instant::now())
            {
                break;
            }
            attempts += 1;
            notified = false;
            crate::trace!("Bluetooth uncached service query {attempts}");
            query = Some(device.GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)?);
        }
        thread::sleep(LINK_CHECK);
    }
    if let Some(op) = query {
        op.Cancel()?;
    }
    device.Close()
}

pub fn discover_link(probe: LinkProbe, notify: impl Fn() + Send + 'static) -> Result<(), String> {
    thread::Builder::new()
        .name("bluetooth-discovery".into())
        .spawn(move || {
            let result = with_endpoint(&probe.id, |_, endpoint| {
                watch_link(endpoint, &probe, notify)
            });
            if let Err(error) = result {
                crate::trace!("Bluetooth link discovery {}: {error}", probe.id);
            }
        })
        .map(|_| ())
        .map_err(|e| format!("Could not start Bluetooth discovery: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    #[test]
    #[ignore = "read-only live hardware capability diagnostic"]
    fn live_capabilities() {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL).unwrap();
            let devices = enumerator
                .EnumAudioEndpoints(
                    windows::Win32::Media::Audio::eAll,
                    windows::Win32::Media::Audio::DEVICE_STATE(
                        windows::Win32::Media::Audio::DEVICE_STATEMASK_ALL,
                    ),
                )
                .unwrap();
            for i in 0..devices.GetCount().unwrap() {
                let device = devices.Item(i).unwrap();
                let id = device.GetId().unwrap();
                let result =
                    control(&enumerator, &device).and_then(|c| supports(&c, Action::Reconnect));
                println!("{} reconnect={result:?}", id.to_string().unwrap());
                CoTaskMemFree(Some(id.0.cast::<c_void>()));
            }
            drop(devices);
            drop(enumerator);
            CoUninitialize();
        }
    }
}
