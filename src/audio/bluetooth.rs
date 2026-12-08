//! Reconnect or disconnect paired Bluetooth audio through the adapter's KS filter, not pairing
//! or radio resets. A successful GET only acknowledges a request; endpoint notifications confirm
//! the state change.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use windows::core::{IUnknown, PCWSTR};
use windows::Win32::Media::Audio::{
    IDeviceTopology, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, KSPROPSETID_BtAudio, KSIDENTIFIER, KSIDENTIFIER_0, KSIDENTIFIER_0_0,
    KSPROPERTY_ONESHOT_DISCONNECT, KSPROPERTY_ONESHOT_RECONNECT, KSPROPERTY_TYPE_BASICSUPPORT,
    KSPROPERTY_TYPE_GET,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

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

fn request(id: &str, action: Action) -> Result<(), String> {
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(|e| format!("Could not initialise Bluetooth {}: {e}", action.name()))?;
    let _com = Com;
    let request = || -> windows::core::Result<()> {
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL)?;
            let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
            let endpoint = enumerator.GetDevice(PCWSTR(wide.as_ptr()))?;
            let control = control(&enumerator, &endpoint)?;
            if !supports(&control, action)? {
                return Err(windows::core::Error::new(
                    windows::core::HRESULT(0x80004001u32 as i32),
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
        }
    };
    request().map_err(|e| format!("Bluetooth {} request failed: {e}", action.name()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
