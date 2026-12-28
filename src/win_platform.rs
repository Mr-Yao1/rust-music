#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;

    const DWMWA_USE_IMMERSIVE_DARK_MODE_OLD: u32 = 19; // Win10 18985..19040
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20; // Win10 19041+ & Win11
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33; // Win11 (22000+)
    const DWMWCP_ROUND: u32 = 2;

    #[repr(C)]
    struct OsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(lp_version_information: *mut OsVersionInfoW) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> *mut c_void;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    fn find_hwnd(title: &str) -> *mut c_void {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) }
    }

    pub fn windows_build() -> u32 {
        let mut info = OsVersionInfoW {
            dw_os_version_info_size: std::mem::size_of::<OsVersionInfoW>() as u32,
            dw_major_version: 0,
            dw_minor_version: 0,
            dw_build_number: 0,
            dw_platform_id: 0,
            sz_csd_version: [0; 128],
        };
        unsafe {
            if RtlGetVersion(&mut info) == 0 {
                info.dw_build_number
            } else {
                0
            }
        }
    }

    pub fn is_win11() -> bool {
        windows_build() >= 22000
    }

    /// Sync native Windows 10/11 title bar dark mode and Win11 rounded corners.
    pub fn apply_main_window_chrome(title: &str, dark: bool) -> bool {
        let hwnd = find_hwnd(title);
        if hwnd.is_null() {
            return false;
        }
        let val: i32 = if dark { 1 } else { 0 };
        unsafe {
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &val as *const _ as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
            if hr != 0 {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE_OLD,
                    &val as *const _ as *const c_void,
                    std::mem::size_of::<i32>() as u32,
                );
            }
            if is_win11() {
                let corner = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &corner as *const _ as *const c_void,
                    std::mem::size_of::<u32>() as u32,
                );
            }
        }
        true
    }
}

#[cfg(target_os = "windows")]
pub use imp::apply_main_window_chrome;

#[cfg(not(target_os = "windows"))]
pub fn apply_main_window_chrome(_title: &str, _dark: bool) -> bool {
    true
}

#[cfg(not(target_os = "windows"))]
pub fn windows_build() -> u32 {
    0
}

#[cfg(not(target_os = "windows"))]
pub fn is_win11() -> bool {
    false
}
