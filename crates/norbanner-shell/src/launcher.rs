//! Open a validated local media file in its Windows default application.
use windows::{core::{HSTRING, PCWSTR, w}, Win32::{System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE}, UI::{Shell::{ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC}, WindowsAndMessaging::SW_SHOWNORMAL}}};

pub fn open(path: &str) -> Result<(), windows::core::Error> {
    let target=HSTRING::from(path);
    // Activation completes before the temporary strings and worker go away.
    unsafe {
        let initialized=CoInitializeEx(None,COINIT_APARTMENTTHREADED|COINIT_DISABLE_OLE1DDE).is_ok();
        let mut request=SHELLEXECUTEINFOW {
            cbSize:size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask:SEE_MASK_NOASYNC|SEE_MASK_FLAG_NO_UI,
            lpVerb:w!("open"),lpFile:PCWSTR(target.as_ptr()),nShow:SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let result=ShellExecuteExW(&mut request);
        if initialized { CoUninitialize(); }
        result
    }
}
