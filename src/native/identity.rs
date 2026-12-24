//! Extract the same EDID identity as wlroots (when libdisplay-info is installed).
//! Open it only when probing the opted-in multi-output backend.
use std::ffi::{c_char, c_void, CStr};

type Parse = unsafe extern "C" fn(*const c_void, usize) -> *mut c_void;
type Destroy = unsafe extern "C" fn(*mut c_void);
type Get = unsafe extern "C" fn(*const c_void) -> *mut c_char;

pub(super) struct DisplayInfo {
    handle: *mut c_void,
    #[cfg(test)]
    soname: &'static CStr,
}

impl DisplayInfo {
    pub(super) fn open() -> Option<Self> {
        // The high-level EDID API is available in libdisplay-info 0.1–0.4.
        for name in [
            c"libdisplay-info.so.4",
            c"libdisplay-info.so.3",
            c"libdisplay-info.so.2",
            c"libdisplay-info.so.1",
        ] {
            let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LOCAL | libc::RTLD_NOW) };
            if !handle.is_null() {
                return Some(Self {
                    handle,
                    #[cfg(test)]
                    soname: name,
                });
            }
        }
        None
    }

    pub(super) fn identity(&self, edid: &[u8]) -> Option<(String, String, String)> {
        unsafe {
            let parse = libc::dlsym(self.handle, c"di_info_parse_edid".as_ptr());
            let destroy = libc::dlsym(self.handle, c"di_info_destroy".as_ptr());
            let make = libc::dlsym(self.handle, c"di_info_get_make".as_ptr());
            let model = libc::dlsym(self.handle, c"di_info_get_model".as_ptr());
            let serial = libc::dlsym(self.handle, c"di_info_get_serial".as_ptr());
            if [parse, destroy, make, model, serial]
                .iter()
                .any(|p| p.is_null())
            {
                return None;
            }
            let parse: Parse = std::mem::transmute(parse);
            let destroy: Destroy = std::mem::transmute(destroy);
            let info = parse(edid.as_ptr().cast(), edid.len());
            if info.is_null() {
                return None;
            }
            let get = |function: *mut c_void| {
                let get: Get = std::mem::transmute(function);
                let value = get(info);
                if value.is_null() {
                    return "Unknown".into();
                }
                let s = CStr::from_ptr(value).to_string_lossy().into_owned();
                libc::free(value.cast());
                if s.is_empty() {
                    "Unknown".into()
                } else {
                    s
                }
            };
            let identity = (get(make), get(model), get(serial));
            destroy(info);
            Some(identity)
        }
    }
}

impl Drop for DisplayInfo {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edid() -> [u8; 128] {
        let mut bytes = [0; 128];
        bytes[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        bytes[8..10].copy_from_slice(&((12u16 << 10) | (5 << 5) | 14).to_be_bytes());
        bytes[10..12].copy_from_slice(&0x4094u16.to_le_bytes());
        bytes[16..25].copy_from_slice(&[1, 30, 1, 4, 0x80, 30, 17, 120, 0]);
        bytes[38..54].fill(1);
        for i in [54, 72, 90, 108] {
            bytes[i + 3] = 0x10;
        }
        bytes
    }

    fn checksum(bytes: &mut [u8; 128]) {
        bytes[127] = 0;
        bytes[127] = 0u8.wrapping_sub(bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b)));
    }

    #[test]
    fn wlroots_style_edid_identity() {
        let Some(lib) = DisplayInfo::open() else {
            assert!(
                std::env::var_os("VIWM_REQUIRE_EDID_TEST").is_none(),
                "libdisplay-info is required by the EDID CI test"
            );
            return;
        };
        if let Some(expected) = std::env::var_os("VIWM_REQUIRE_EDID_SONAME") {
            assert_eq!(lib.soname.to_str().unwrap(), expected.to_str().unwrap());
        }
        let mut bytes = edid();
        checksum(&mut bytes);
        let (make, model, serial) = lib.identity(&bytes).unwrap();
        assert_eq!(
            (make.as_str(), model.as_str(), serial.as_str()),
            ("Lenovo Group Limited", "0x4094", "Unknown")
        );
        bytes[54..72].copy_from_slice(b"\0\0\0\xfc\0Fixture Panel");
        bytes[72..90].copy_from_slice(b"\0\0\0\xff\0SERIAL-12345\n");
        checksum(&mut bytes);
        let (_, model, serial) = lib.identity(&bytes).unwrap();
        assert_eq!(
            (model.as_str(), serial.as_str()),
            ("Fixture Panel", "SERIAL-12345")
        );
        assert!(lib.identity(&[0; 3]).is_none());
    }
}
