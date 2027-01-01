//! Enumerates video capture devices (webcams, capture cards, virtual cameras) via WinRT.

use windows::Devices::Enumeration::{DeviceClass, DeviceInformation};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

/// Returns `(device_id, friendly_name)` for every active video capture device.
pub fn list() -> Vec<(String, String)> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let mut out = Vec::new();
    let Ok(op) = DeviceInformation::FindAllAsyncDeviceClass(DeviceClass::VideoCapture) else {
        return out;
    };
    let Ok(collection) = op.get() else {
        return out;
    };
    let count = collection.Size().unwrap_or(0);
    for i in 0..count {
        if let Ok(info) = collection.GetAt(i) {
            let id = info.Id().map(|s| s.to_string()).unwrap_or_default();
            let name = info
                .Name()
                .map(|s| s.to_string())
                .unwrap_or_else(|_| "Video device".to_string());
            if !id.is_empty() {
                out.push((id, name));
            }
        }
    }
    out
}
