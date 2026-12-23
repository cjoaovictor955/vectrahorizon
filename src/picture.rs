//! WebView2 owns the floating player. Remove only its extra taskbar button,
//! leaving the window, its owner, its styles and the browser's icon intact.
use crate::{Msg, Tab, native::post};
use std::rc::Rc;
use windows::Win32::{
    Foundation::HWND,
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        Shell::{ITaskbarList, TaskbarList},
        WindowsAndMessaging::*,
    },
};

pub(super) struct Watch {
    process: u32,
    hook: HWINEVENTHOOK,
}

impl Watch {
    pub(super) fn attach(tabs: &[Tab], process: u32) -> Option<Rc<Self>> {
        // Zero would subscribe to unrelated processes on the desktop.
        if process == 0 {
            return None;
        }
        if let Some(watch) = tabs
            .iter()
            .filter_map(|tab| tab.picture.as_ref())
            .find(|watch| watch.process == process)
        {
            return Some(Rc::clone(watch));
        }
        // SAFETY: out-of-context events run on this UI thread. No DLL,
        // borrowed state or cross-process callback is installed.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                None,
                Some(shown),
                process,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_invalid() {
            #[cfg(feature = "dev-mcp")]
            eprintln!("Observador da janela de vídeo indisponível.");
            return None;
        }
        Some(Rc::new(Self { process, hook }))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the final tab releases its hook on the registering thread.
        if !unsafe { UnhookWinEvent(self.hook) }.as_bool() {
            #[cfg(feature = "dev-mcp")]
            eprintln!("Falha ao liberar o observador da janela de vídeo.");
        }
    }
}

#[derive(Debug)]
pub(super) struct Shown {
    hook: usize,
    window: usize,
    thread: u32,
}

unsafe extern "system" fn shown(
    hook: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    thread: u32,
    _: u32,
) {
    if object == OBJID_WINDOW.0 && child == 0 && !hwnd.is_invalid() && thread != 0 {
        post(Msg::Picture(Shown {
            hook: hook.0 as usize,
            window: hwnd.0 as usize,
            thread,
        }));
    }
}

impl Shown {
    pub(super) fn hide_button(self, tabs: &[Tab]) {
        let Some(watch) = tabs
            .iter()
            .filter_map(|tab| tab.picture.as_ref())
            .find(|watch| watch.hook.0 as usize == self.hook)
        else {
            return;
        };
        let hwnd = HWND(self.window as _);
        let mut pid = 0;
        let mut class = [0; 64];
        let mut title = [0; 64];
        // SAFETY: queued HWNDs can be stale. Only query their identity and
        // fixed-size buffers. Recheck ownership after reentrant COM calls.
        unsafe {
            if GetWindowThreadProcessId(hwnd, Some(&mut pid)) != self.thread
                || pid != watch.process
                || !IsWindowVisible(hwnd).as_bool()
                || GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CHILD.0 != 0
                || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0
                || GetWindow(hwnd, GW_OWNER).is_ok()
            {
                return;
            }
            let n = GetClassNameW(hwnd, &mut class) as usize;
            if !class[..n]
                .iter()
                .copied()
                .eq("Chrome_WidgetWin_1".encode_utf16())
            {
                return;
            }
            let n = GetWindowTextW(hwnd, &mut title) as usize;
            if !title[..n]
                .iter()
                .copied()
                .eq("Picture-in-picture".encode_utf16())
            {
                return;
            }
            // Taskbar integration is optional. An unavailable shell must
            // never prevent playback or close the WebView.
            let result =
                CoCreateInstance::<_, ITaskbarList>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                    .and_then(|list| {
                        list.HrInit()?;
                        if GetWindowThreadProcessId(hwnd, Some(&mut pid)) == self.thread
                            && pid == watch.process
                        {
                            list.DeleteTab(hwnd)?;
                        }
                        Ok(())
                    });
            if result.is_err() {
                #[cfg(feature = "dev-mcp")]
                eprintln!("Falha ao ocultar o botão extra do vídeo.");
            }
        }
    }
}
