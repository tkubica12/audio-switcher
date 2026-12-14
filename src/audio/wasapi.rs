//! Core Audio backend: endpoint enumeration, defaults, volume and change notifications.
//!
//! Notification callbacks run on foreign threads. They never touch application state;
//! they only raise atomic dirty flags and post one message to the UI thread, which
//! debounces and then calls [`Backend::refresh`]. No polling is needed while idle.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::Arc;

use windows::core::{implement, IUnknown, GUID, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::{HWND, LPARAM, PROPERTYKEY, WPARAM};
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole, IMMDevice,
    IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator,
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, DEVICE_STATEMASK_ALL,
};
use windows::Win32::System::Com::StructuredStorage::{
    PropVariantClear, PropVariantToStringAlloc, PropVariantToUInt32WithDefault,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::policy::PolicyConfig;
use super::{
    Backend, DevState, Endpoint, Flow, Role, Snapshot, Volume, DIRTY_DEFAULTS, DIRTY_TOPOLOGY,
    DIRTY_VOLUME,
};

/// Event context passed with our own volume changes so that their notifications are
/// not treated as external changes.
const OWN_CONTEXT: GUID = GUID::from_u128(0x2f1c8a3e_5b47_4d90_9e0a_6c1db752a4f3);

const PKEY_FORM_FACTOR: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
    pid: 0,
};
const FMTID_DEVICE_PROPS: GUID = GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0);
const FMTID_DEVICE_INTERFACE: GUID = GUID::from_u128(0x026e516e_b814_414b_83cd_856d6fef4822);

struct Shared {
    dirty: AtomicU32,
    hwnd: AtomicIsize,
    msg: u32,
}

impl Shared {
    fn raise(&self, flags: u32) {
        // Only the first flag after a drain posts a message; the rest coalesce.
        if self.dirty.fetch_or(flags, Ordering::SeqCst) == 0 {
            let hwnd = HWND(self.hwnd.load(Ordering::SeqCst) as *mut c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), self.msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

#[implement(IMMNotificationClient)]
struct DeviceEvents {
    shared: Arc<Shared>,
}

#[allow(non_snake_case)]
impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(
        &self,
        _device_id: &PCWSTR,
        _new_state: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        self.shared
            .raise(DIRTY_TOPOLOGY | DIRTY_DEFAULTS | DIRTY_VOLUME);
        Ok(())
    }

    fn OnDeviceAdded(&self, _device_id: &PCWSTR) -> windows::core::Result<()> {
        self.shared
            .raise(DIRTY_TOPOLOGY | DIRTY_DEFAULTS | DIRTY_VOLUME);
        Ok(())
    }

    fn OnDeviceRemoved(&self, _device_id: &PCWSTR) -> windows::core::Result<()> {
        self.shared
            .raise(DIRTY_TOPOLOGY | DIRTY_DEFAULTS | DIRTY_VOLUME);
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        _flow: EDataFlow,
        _role: ERole,
        _default_device_id: &PCWSTR,
    ) -> windows::core::Result<()> {
        self.shared.raise(DIRTY_DEFAULTS | DIRTY_VOLUME);
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _device_id: &PCWSTR,
        key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        // Property changes are frequent; only renames matter to us.
        let renamed = (key.fmtid == FMTID_DEVICE_PROPS && (key.pid == 14 || key.pid == 2))
            || (key.fmtid == FMTID_DEVICE_INTERFACE && key.pid == 2);
        if renamed {
            self.shared.raise(DIRTY_TOPOLOGY);
        }
        Ok(())
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeEvents {
    shared: Arc<Shared>,
}

#[allow(non_snake_case)]
impl IAudioEndpointVolumeCallback_Impl for VolumeEvents_Impl {
    fn OnNotify(&self, notify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        let own = !notify.is_null() && unsafe { (*notify).guidEventContext } == OWN_CONTEXT;
        if !own {
            self.shared.raise(DIRTY_VOLUME);
        }
        Ok(())
    }
}

#[derive(Default)]
struct State {
    snapshot: Snapshot,
    /// Friendly name and form factor per endpoint id. Only active endpoints are re-read
    /// on a topology change; the others are served from here.
    props: HashMap<String, (String, u32)>,
    reconnect: HashMap<String, bool>,
    watchers: HashMap<String, IAudioEndpointVolume>,
}

pub struct Wasapi {
    enumerator: IMMDeviceEnumerator,
    shared: Arc<Shared>,
    events: IMMNotificationClient,
    volume_callback: IAudioEndpointVolumeCallback,
    policy: RefCell<Option<PolicyConfig>>,
    state: RefCell<State>,
}

impl Wasapi {
    /// COM must be initialised on the calling thread. `msg` is posted to `hwnd` whenever
    /// something changed; call [`Backend::take_dirty`] then.
    pub fn new(hwnd: HWND, msg: u32) -> Result<Wasapi, String> {
        let shared = Arc::new(Shared {
            dirty: AtomicU32::new(0),
            hwnd: AtomicIsize::new(hwnd.0 as isize),
            msg,
        });
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL) }
                .map_err(|e| format!("cannot create the device enumerator: {e}"))?;
        let events: IMMNotificationClient = DeviceEvents {
            shared: shared.clone(),
        }
        .into();
        let volume_callback: IAudioEndpointVolumeCallback = VolumeEvents {
            shared: shared.clone(),
        }
        .into();
        unsafe { enumerator.RegisterEndpointNotificationCallback(&events) }
            .map_err(|e| format!("cannot register for device notifications: {e}"))?;
        Ok(Wasapi {
            enumerator,
            shared,
            events,
            volume_callback,
            policy: RefCell::new(None),
            state: RefCell::new(State::default()),
        })
    }

    fn activate_volume(&self, id: &str) -> Option<IAudioEndpointVolume> {
        let wide = wide(id);
        unsafe {
            let device = self.enumerator.GetDevice(PCWSTR(wide.as_ptr())).ok()?;
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
            volume
                .RegisterControlChangeNotify(&self.volume_callback)
                .ok()?;
            Some(volume)
        }
    }

    fn drop_watcher(&self, volume: &IAudioEndpointVolume) {
        unsafe {
            let _ = volume.UnregisterControlChangeNotify(&self.volume_callback);
        }
    }

    fn read_topology(&self, st: &mut State) {
        let mut endpoints = Vec::new();
        for flow in Flow::ALL {
            let collection = unsafe {
                self.enumerator
                    .EnumAudioEndpoints(eflow(flow), DEVICE_STATE(DEVICE_STATEMASK_ALL))
            };
            let Ok(collection) = collection else { continue };
            let count = unsafe { collection.GetCount() }.unwrap_or(0);
            for i in 0..count {
                let Ok(device) = (unsafe { collection.Item(i) }) else {
                    continue;
                };
                let Some(id) = (unsafe { device_id(&device) }) else {
                    continue;
                };
                let bits = unsafe { device.GetState() }.map(|s| s.0).unwrap_or(4);
                let state = DevState::from_bits(bits);
                let can_reconnect = if state == DevState::NotPresent {
                    false
                } else {
                    let supported = st.reconnect.get(&id).copied().unwrap_or_else(|| {
                        super::bluetooth::can_reconnect(&self.enumerator, &device)
                    });
                    // A radio/adapter can be unavailable temporarily; do not cache that failure.
                    if supported {
                        st.reconnect.insert(id.clone(), true);
                    }
                    supported
                };
                let cached = st.props.get(&id).cloned();
                let (name, form_factor) = match cached {
                    Some(props) if !state.is_active() => props,
                    _ => {
                        let mut props = unsafe { read_props(&device) };
                        if props.0.is_empty() {
                            props.0 = st
                                .props
                                .get(&id)
                                .map(|p| p.0.clone())
                                .unwrap_or_else(|| "Unknown audio device".to_string());
                        }
                        st.props.insert(id.clone(), props.clone());
                        props
                    }
                };
                endpoints.push(Endpoint {
                    id,
                    name,
                    flow,
                    state,
                    form_factor,
                    can_reconnect,
                });
            }
        }
        st.snapshot.endpoints = endpoints;
        self.sync_watchers(st);
    }

    /// Keeps exactly one registered `IAudioEndpointVolume` per active endpoint.
    fn sync_watchers(&self, st: &mut State) {
        let active: Vec<String> = st
            .snapshot
            .endpoints
            .iter()
            .filter(|e| e.state.is_active())
            .map(|e| e.id.clone())
            .collect();
        let stale: Vec<String> = st
            .watchers
            .keys()
            .filter(|id| !active.contains(id))
            .cloned()
            .collect();
        for id in stale {
            if let Some(volume) = st.watchers.remove(&id) {
                self.drop_watcher(&volume);
            }
        }
        for id in active {
            if let std::collections::hash_map::Entry::Vacant(slot) = st.watchers.entry(id.clone()) {
                if let Some(volume) = self.activate_volume(&id) {
                    slot.insert(volume);
                }
            }
        }
    }

    fn read_defaults(&self, st: &mut State) {
        let mut defaults = HashMap::new();
        for flow in Flow::ALL {
            for role in Role::ALL {
                let id = unsafe {
                    self.enumerator
                        .GetDefaultAudioEndpoint(eflow(flow), erole(role))
                        .ok()
                        .and_then(|d| device_id(&d))
                };
                if let Some(id) = id {
                    defaults.insert((flow, role), id);
                }
            }
        }
        st.snapshot.defaults = defaults;
    }

    fn read_volumes(&self, st: &mut State) {
        let mut volumes = HashMap::new();
        let mut broken = Vec::new();
        for (id, watcher) in &st.watchers {
            match read_volume(watcher) {
                Some(v) => {
                    volumes.insert(id.clone(), v);
                }
                None => broken.push(id.clone()),
            }
        }
        // A device that was re-initialised invalidates its interface; try once more.
        for id in broken {
            if let Some(old) = st.watchers.remove(&id) {
                self.drop_watcher(&old);
            }
            if let Some(fresh) = self.activate_volume(&id) {
                if let Some(v) = read_volume(&fresh) {
                    volumes.insert(id.clone(), v);
                }
                st.watchers.insert(id, fresh);
            }
        }
        st.snapshot.volumes = volumes;
    }
}

impl Backend for Wasapi {
    fn refresh(&self, dirty: u32) -> Snapshot {
        let mut st = self.state.borrow_mut();
        let first = st.snapshot.endpoints.is_empty() && st.snapshot.defaults.is_empty();
        let dirty = if first { u32::MAX } else { dirty };
        if dirty & DIRTY_TOPOLOGY != 0 {
            self.read_topology(&mut st);
        }
        if dirty & (DIRTY_TOPOLOGY | DIRTY_DEFAULTS) != 0 {
            self.read_defaults(&mut st);
        }
        if dirty & (DIRTY_TOPOLOGY | DIRTY_VOLUME | DIRTY_DEFAULTS) != 0 {
            self.read_volumes(&mut st);
        }
        st.snapshot.clone()
    }

    fn take_dirty(&self) -> u32 {
        self.shared.dirty.swap(0, Ordering::SeqCst)
    }

    fn set_default(&self, id: &str, roles: &[Role]) -> Result<(), String> {
        let mut policy = self.policy.borrow_mut();
        if policy.is_none() {
            *policy = Some(PolicyConfig::new()?);
        }
        let policy = policy.as_ref().expect("policy was just created");
        let mut first_error = None;
        for &role in roles {
            if let Err(e) = policy.set_default(id, erole(role)) {
                first_error.get_or_insert(format!("{}: {e}", role.key()));
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn set_volume(&self, id: &str, level: f32) -> Option<Volume> {
        let mut st = self.state.borrow_mut();
        let watcher = st.watchers.get(id).cloned()?;
        unsafe { watcher.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), &OWN_CONTEXT) }.ok()?;
        let volume = read_volume(&watcher)?;
        st.snapshot.volumes.insert(id.to_string(), volume);
        Some(volume)
    }

    fn set_mute(&self, id: &str, muted: bool) -> Option<Volume> {
        let mut st = self.state.borrow_mut();
        let watcher = st.watchers.get(id).cloned()?;
        unsafe { watcher.SetMute(muted, &OWN_CONTEXT) }.ok()?;
        let volume = read_volume(&watcher)?;
        st.snapshot.volumes.insert(id.to_string(), volume);
        Some(volume)
    }

    fn reconnect(&self, id: &str) -> Result<super::bluetooth::Completion, String> {
        let st = self.state.borrow();
        let supported = st
            .snapshot
            .endpoint(id)
            .is_some_and(|e| e.can_reconnect && e.state == DevState::Unplugged);
        if !supported {
            return Err("This device is not available for Bluetooth reconnect.".into());
        }
        super::bluetooth::start(id.to_string(), super::bluetooth::Action::Reconnect)
    }

    fn discover_link(&self, probe: crate::reconnect::LinkProbe) -> Result<(), String> {
        let shared = self.shared.clone();
        super::bluetooth::discover_link(probe, move || shared.raise(DIRTY_TOPOLOGY))
    }

    fn disconnect(&self, id: &str) -> Result<super::bluetooth::Completion, String> {
        let st = self.state.borrow();
        let supported = st
            .snapshot
            .endpoint(id)
            .is_some_and(|e| e.can_reconnect && e.state.is_active());
        if !supported {
            return Err("This device is not a connected Bluetooth device.".into());
        }
        super::bluetooth::start(id.to_string(), super::bluetooth::Action::Disconnect)
    }
}

impl Drop for Wasapi {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .enumerator
                .UnregisterEndpointNotificationCallback(&self.events);
        }
        let watchers: Vec<IAudioEndpointVolume> = self
            .state
            .get_mut()
            .watchers
            .drain()
            .map(|(_, v)| v)
            .collect();
        for watcher in &watchers {
            self.drop_watcher(watcher);
        }
    }
}

fn eflow(flow: Flow) -> EDataFlow {
    match flow {
        Flow::Render => eRender,
        Flow::Capture => eCapture,
    }
}

fn erole(role: Role) -> ERole {
    match role {
        Role::Console => eConsole,
        Role::Multimedia => eMultimedia,
        Role::Communications => eCommunications,
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn device_id(device: &IMMDevice) -> Option<String> {
    let ptr = device.GetId().ok()?;
    let id = ptr.to_string().ok();
    CoTaskMemFree(Some(ptr.0 as *const c_void));
    id
}

unsafe fn prop_string(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    let mut value = store.GetValue(key).ok()?;
    let text = PropVariantToStringAlloc(&value).ok().and_then(|ptr| {
        let text = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0 as *const c_void));
        text
    });
    let _ = PropVariantClear(&mut value);
    text.filter(|t| !t.trim().is_empty())
}

unsafe fn prop_u32(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<u32> {
    let mut value = store.GetValue(key).ok()?;
    let number = PropVariantToUInt32WithDefault(&value, u32::MAX);
    let _ = PropVariantClear(&mut value);
    (number != u32::MAX).then_some(number)
}

unsafe fn read_props(device: &IMMDevice) -> (String, u32) {
    let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
        return (String::new(), 0);
    };
    let name = prop_string(&store, &PKEY_Device_FriendlyName)
        .or_else(|| prop_string(&store, &PKEY_Device_DeviceDesc))
        .unwrap_or_default();
    let form_factor = prop_u32(&store, &PKEY_FORM_FACTOR).unwrap_or(0);
    (name, form_factor)
}

fn read_volume(volume: &IAudioEndpointVolume) -> Option<Volume> {
    unsafe {
        let level = volume.GetMasterVolumeLevelScalar().ok()?;
        let muted = volume.GetMute().map(|m| m.as_bool()).unwrap_or(false);
        Some(Volume { level, muted })
    }
}
