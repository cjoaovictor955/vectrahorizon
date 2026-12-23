//! Reuse the PNG supplied by WebView2. No favicon lookup service or disk cache.
use crate::{Msg, native::post};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use webview2_com::{
    FaviconChangedEventHandler, GetFaviconCompletedHandler, Microsoft::Web::WebView2::Win32::*,
};
use windows::core::Interface;

type Pixels = [u32; 20 * 20];

unsafe extern "C" {
    fn vh_decode_icon(stream: *mut std::ffi::c_void, pixels: *mut u32) -> i32;
    fn vh_icon(index: i32, pixels: *const u32);
}

#[derive(Default)]
pub(crate) struct Icon {
    generation: Cell<u64>,
    pixels: RefCell<Option<Box<Pixels>>>,
}

impl Icon {
    pub fn show(&self, index: usize) {
        let pixels = self.pixels.borrow();
        let source = pixels.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
        // SAFETY: the UI copies 400 initialized pixels synchronously. Null clears the slot.
        unsafe { vh_icon(index as i32, source) }
    }

    fn replace(&self, id: u64, image: Option<Box<Pixels>>) {
        let mut pixels = self.pixels.borrow_mut();
        if *pixels != image {
            *pixels = image;
            post(Msg::Favicon(id));
        }
    }
}

pub fn watch(core: &ICoreWebView2, tab: &crate::Tab) -> windows::core::Result<()> {
    let owner = Rc::downgrade(&tab.page);
    let id = tab.id;
    let mut token = 0;
    let source = core.cast::<ICoreWebView2_15>()?;
    // SAFETY: WebView2 owns both callbacks and invokes them on its STA. Neither
    // retains the controller. A late result can only update its original page.
    unsafe {
        source.add_FaviconChanged(
            &FaviconChangedEventHandler::create(Box::new(move |sender, _| {
                let (Some(core), Some(page)) = (sender, owner.upgrade()) else {
                    return Ok(());
                };
                let serial = page.icon.generation.get().wrapping_add(1);
                page.icon.generation.set(serial);
                let weak = owner.clone();
                let callback =
                    GetFaviconCompletedHandler::create(Box::new(move |status, stream| {
                        let Some(page) = weak.upgrade() else {
                            return Ok(());
                        };
                        if page.icon.generation.get() != serial {
                            return Ok(());
                        }
                        let image = stream.filter(|_| status.is_ok()).and_then(|s| {
                            let mut rgba = Box::new([0u32; 400]);
                            // The COM stream and output allocation remain live throughout decoding.
                            (vh_decode_icon(s.as_raw(), rgba.as_mut_ptr()) != 0).then_some(rgba)
                        });
                        page.icon.replace(id, image);
                        Ok(())
                    }));
                if core
                    .cast::<ICoreWebView2_15>()?
                    .GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &callback)
                    .is_err()
                {
                    page.icon.replace(id, None);
                }
                Ok(())
            })),
            &mut token,
        )
    }
}
