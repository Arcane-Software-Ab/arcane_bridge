//! Grab cursor for menu-bar sections.
//!
//! The bar must not become the active app, so macOS will not apply the CSS
//! cursor. A tracking area sets the hand cursor directly while the pointer is
//! over a movable section.

use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitKind {
    Grab,
    Pointer,
}

#[derive(Clone, Copy)]
struct HitRect {
    x: f64,
    width: f64,
    kind: HitKind,
}

static HITS: Mutex<Vec<HitRect>> = Mutex::new(Vec::new());
static CURSOR_WINDOW: Mutex<usize> = Mutex::new(0);

pub fn set_section_rects(rects: &[(f64, f64, f64, f64, bool)]) {
    let next = rects
        .iter()
        .filter(|rect| rect.2 > 0.0)
        .map(|rect| HitRect {
            x: rect.0,
            width: rect.2,
            kind: if rect.4 { HitKind::Pointer } else { HitKind::Grab },
        })
        .collect();
    *HITS.lock().unwrap_or_else(|poison| poison.into_inner()) = next;
}

pub fn install(window: &tauri::WebviewWindow) {
    #[cfg(target_os = "macos")]
    install_macos(window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

#[cfg(target_os = "macos")]
fn hit_kind(x: f64) -> Option<HitKind> {
    let hits = HITS.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut grab = false;
    for hit in hits.iter() {
        if x < hit.x - 6.0 || x > hit.x + hit.width + 6.0 {
            continue;
        }
        if hit.kind == HitKind::Pointer {
            return Some(HitKind::Pointer);
        }
        grab = true;
    }
    if grab { Some(HitKind::Grab) } else { None }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::Mutex;

    use objc2::encode::{Encode, Encoding, RefEncode};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject};
    use objc2::{class, define_class, msg_send, AnyThread};

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct NsPoint {
        pub x: f64,
        pub y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct NsSize {
        pub width: f64,
        pub height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct NsRect {
        pub origin: NsPoint,
        pub size: NsSize,
    }

    unsafe impl Encode for NsPoint {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }
    unsafe impl RefEncode for NsPoint {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
    }
    unsafe impl Encode for NsSize {
        const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
    }
    unsafe impl RefEncode for NsSize {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
    }
    unsafe impl Encode for NsRect {
        const ENCODING: Encoding =
            Encoding::Struct("CGRect", &[NsPoint::ENCODING, NsSize::ENCODING]);
    }
    unsafe impl RefEncode for NsRect {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
    }

    fn set_named_cursor(name: &str) {
        unsafe {
            let cursor: *mut AnyObject = match name {
                "openHandCursor" => msg_send![class!(NSCursor), openHandCursor],
                "closedHandCursor" => msg_send![class!(NSCursor), closedHandCursor],
                "pointingHandCursor" => msg_send![class!(NSCursor), pointingHandCursor],
                _ => msg_send![class!(NSCursor), arrowCursor],
            };
            if !cursor.is_null() {
                let _: () = msg_send![cursor, set];
            }
        }
    }

    fn apply_cursor(event: &AnyObject) {
        unsafe {
            let window: *mut AnyObject = msg_send![event, window];
            if window.is_null() {
                return;
            }
            let view: *mut AnyObject = msg_send![window, contentView];
            if view.is_null() {
                return;
            }
            let point: NsPoint = msg_send![event, locationInWindow];
            let local: NsPoint =
                msg_send![view, convertPoint: point, fromView: std::ptr::null::<AnyObject>()];
            let flipped: bool = msg_send![view, isFlipped];
            let bounds: NsRect = msg_send![view, bounds];
            let x = local.x;
            let y = if flipped {
                local.y
            } else {
                bounds.size.height - local.y
            };
            let _ = y;
            let buttons: usize = msg_send![class!(NSEvent), pressedMouseButtons];
            match super::hit_kind(x) {
                Some(super::HitKind::Pointer) => set_named_cursor("pointingHandCursor"),
                Some(super::HitKind::Grab) if buttons != 0 => set_named_cursor("closedHandCursor"),
                Some(super::HitKind::Grab) => set_named_cursor("openHandCursor"),
                None => set_named_cursor("arrowCursor"),
            }
        }
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "ArcaneMenuBarCursor"]
        struct MenuBarCursor;

        impl MenuBarCursor {
            #[unsafe(method(cursorUpdate:))]
            fn cursor_update(&self, event: &AnyObject) {
                let _ = self;
                apply_cursor(event);
            }

            #[unsafe(method(mouseMoved:))]
            fn mouse_moved(&self, event: &AnyObject) {
                let _ = self;
                apply_cursor(event);
            }

            #[unsafe(method(mouseEntered:))]
            fn mouse_entered(&self, event: &AnyObject) {
                let _ = self;
                apply_cursor(event);
            }

            #[unsafe(method(mouseExited:))]
            fn mouse_exited(&self, _event: &AnyObject) {
                let _ = self;
                set_named_cursor("arrowCursor");
            }

            #[unsafe(method(cursorTick:))]
            fn cursor_tick(&self, _timer: &AnyObject) {
                let _ = self;
                tick_cursor();
            }
        }
    );

    fn tick_cursor() {
        let window = *super::CURSOR_WINDOW.lock().unwrap_or_else(|poison| poison.into_inner());
        if window == 0 {
            return;
        }
        unsafe {
            let window = &*(window as *mut AnyObject);
            let mouse: NsPoint = msg_send![class!(NSEvent), mouseLocation];
            let frame: NsRect = msg_send![window, frame];
            let x = mouse.x - frame.origin.x;
            let y = mouse.y - frame.origin.y;
            let inside = x >= 0.0 && y >= 0.0 && x <= frame.size.width && y <= frame.size.height;
            if !inside {
                if INSIDE.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    set_named_cursor("arrowCursor");
                }
                return;
            }
            INSIDE.store(true, std::sync::atomic::Ordering::SeqCst);
            let buttons: usize = msg_send![class!(NSEvent), pressedMouseButtons];
            let kind = if buttons != 0 {
                HELD_KIND.lock().unwrap_or_else(|poison| poison.into_inner()).or(super::hit_kind(x))
            } else {
                let kind = super::hit_kind(x);
                *HELD_KIND.lock().unwrap_or_else(|poison| poison.into_inner()) = kind;
                kind
            };
            match kind {
                Some(super::HitKind::Pointer) => set_named_cursor("pointingHandCursor"),
                Some(super::HitKind::Grab) if buttons != 0 => set_named_cursor("closedHandCursor"),
                Some(super::HitKind::Grab) => set_named_cursor("openHandCursor"),
                _ => set_named_cursor("arrowCursor"),
            }
        }
    }

    static INSIDE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static HELD_KIND: Mutex<Option<super::HitKind>> = Mutex::new(None);

    pub fn install(window: &tauri::WebviewWindow) {
        let Ok(view) = window.ns_view() else {
            return;
        };
        let Ok(ns_window) = window.ns_window() else {
            return;
        };
        unsafe {
            let ns_window = &*(ns_window as *mut AnyObject);
            let view = &*(view as *mut AnyObject);
            let accepts_moved: bool = msg_send![
                ns_window,
                respondsToSelector: objc2::sel!(setAcceptsMouseMovedEvents:)
            ];
            if accepts_moved {
                let _: () = msg_send![ns_window, setAcceptsMouseMovedEvents: true];
            }
            let prevents: bool = msg_send![
                ns_window,
                respondsToSelector: objc2::sel!(_setPreventsActivation:)
            ];
            if prevents {
                let _: () = msg_send![ns_window, _setPreventsActivation: true];
            }

            *super::CURSOR_WINDOW.lock().unwrap_or_else(|poison| poison.into_inner()) =
                ns_window as *const AnyObject as usize;
            let tracker: Retained<MenuBarCursor> = msg_send![MenuBarCursor::alloc(), init];
            let timer: *mut AnyObject = msg_send![
                class!(NSTimer),
                timerWithTimeInterval: 0.05_f64,
                target: &*tracker,
                selector: objc2::sel!(cursorTick:),
                userInfo: std::ptr::null::<AnyObject>(),
                repeats: true
            ];
            let run_loop: *mut AnyObject = msg_send![class!(NSRunLoop), mainRunLoop];
            let mode: *mut AnyObject = msg_send![
                class!(NSString),
                stringWithUTF8String: b"NSRunLoopCommonModes\0".as_ptr()
            ];
            let _: () = msg_send![run_loop, addTimer: timer, forMode: mode];
            let rect = NsRect {
                origin: NsPoint { x: 0.0, y: 0.0 },
                size: NsSize {
                    width: 0.0,
                    height: 0.0,
                },
            };
            // Entered/exited, moved, cursor update, active when this app is not front,
            // follow the visible rect, and keep working during a drag.
            let options: usize = 0x01 | 0x02 | 0x04 | 0x80 | 0x200 | 0x400;
            let area_alloc: *mut AnyObject = msg_send![class!(NSTrackingArea), alloc];
            let area: *mut AnyObject = msg_send![
                area_alloc,
                initWithRect: rect,
                options: options,
                owner: &*tracker,
                userInfo: std::ptr::null::<AnyObject>()
            ];
            let area = Retained::from_raw(area).expect("tracking area");
            let _: () = msg_send![view, addTrackingArea: &*area];
            std::mem::forget(tracker);
        }
    }
}

#[cfg(target_os = "macos")]
fn install_macos(window: &tauri::WebviewWindow) {
    macos::install(window);
}
