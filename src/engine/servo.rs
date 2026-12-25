// servo_view.rs — Embedded Servo engine for Aurora
// Replaces wry content WebView when engine=servo is selected.
//
// Architecture:
//   Aurora tao window → child Win32 HWND (content area only) → WindowRenderingContext (EGL/ANGLE)
//   ServoBuilder → Servo → WebViewBuilder → WebView
//   tao events → servo InputEvent (mouse, keyboard, scroll, resize)
//
// Rendering pattern (matches winit_minimal.rs official example):
//   - spin_event_loop() on every tao event
//   - paint() + present() only when notify_new_frame_ready fires (delegate sets needs_paint flag)
//
// Child window: Servo renders into a child HWND positioned below the toolbar,
//   so it never covers Aurora's wry toolbar.

#![cfg(feature = "servo-engine")]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use dpi::PhysicalSize;
use raw_window_handle::{
    DisplayHandle, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    Win32WindowHandle, WindowHandle, WindowsDisplayHandle,
};
use servo::{
    AllowOrDenyRequest, ContextMenuAction, ContextMenuItem as ServoContextMenuItem,
    Cursor as ServoCursor, DeviceIndependentPixel, DevicePoint, EmbedderControl, EventLoopWaker,
    InputEvent, KeyboardEvent as ServoKeyboardEvent, LoadStatus, MouseButton as ServoMouseButton,
    MouseButtonAction, MouseButtonEvent, MouseMoveEvent, NavigationRequest, Notification,
    PermissionFeature, PermissionRequest, RenderingContext, SelectElementOptionOrOptgroup,
    ServoBuilder, ServoUrl, SimpleDialog as ServoSimpleDialog, WebView, WebViewBuilder,
    WebViewDelegate, WebViewPoint, WheelDelta, WheelEvent, WheelMode, WindowRenderingContext,
};
use servo::protocol_handler::ProtocolHandlerRegistration;
use euclid::Scale;
use tao::event_loop::EventLoopProxy;
use tao::window::Window;

use crate::events::UserEvent;

// ── Win32 child window ────────────────────────────────────────────────────

#[cfg(windows)]
mod child_window {
    use std::ptr;
    use std::sync::Once;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, GetClassInfoExW, GetClassLongPtrW, GetParent, IDC_ARROW,
        LoadCursorW, RegisterClassExW, SendMessageW, SetCursor, SetWindowPos, CS_HREDRAW,
        CS_VREDRAW, GCLP_HCURSOR, SWP_NOACTIVATE, SWP_NOZORDER, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
        WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR,
        WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
    };

    // Custom window class with a WindowProc that REPOSTS mouse events to the
    // tao parent. Background:
    //   - The built-in STATIC class lets clicks reach the parent (Aurora UI
    //     used it from v0.1 through v0.4.3) but it also reset the cursor on
    //     every WM_SETCURSOR, fighting our class-cursor override.
    //   - Replacing STATIC with a vanilla DefWindowProcW class (v0.4.4)
    //     made the cursor stable but ate every mouse message — links and
    //     buttons stopped working.
    //   - Adding WS_EX_TRANSPARENT (v0.4.12) doesn't help on its own
    //     because plain WS_EX_TRANSPARENT requires WS_EX_LAYERED to actually
    //     pass through, and a layered window would break OpenGL rendering.
    // The right answer: keep the custom class so we control WM_SETCURSOR,
    // but explicitly forward WM_MOUSEMOVE / WM_*BUTTON* / WM_MOUSEWHEEL /
    // WM_MOUSEHWHEEL to the parent HWND with screen->client coord conversion
    // so tao's message loop sees them as if they happened on the parent.
    const CLASS_NAME: &[u16] = &[
        b'A' as u16, b'u' as u16, b'r' as u16, b'o' as u16, b'r' as u16, b'a' as u16,
        b'S' as u16, b'e' as u16, b'r' as u16, b'v' as u16, b'o' as u16,
        b'S' as u16, b'u' as u16, b'r' as u16, b'f' as u16, b'a' as u16, b'c' as u16, b'e' as u16,
        0u16,
    ];

    static REGISTERED: Once = Once::new();

    /// Convert lParam (child-relative client coords) to a parent-relative
    /// lParam by going through screen coordinates. Returns the rebuilt LPARAM
    /// (low word = x, high word = y).
    unsafe fn translate_lparam(child: HWND, parent: HWND, lparam: LPARAM) -> LPARAM {
        // Win32 packs x/y as i16 each in the low/high word of lParam.
        let x = (lparam & 0xFFFF) as i16 as i32;
        let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
        let mut pt = POINT { x, y };
        ClientToScreen(child, &mut pt);
        ScreenToClient(parent, &mut pt);
        ((pt.x as i32 & 0xFFFF) | ((pt.y as i32 & 0xFFFF) << 16)) as LPARAM
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            // Cursor: pull the current class cursor (which set_child_window_cursor
            // updates via SetClassLongPtrW(GCLP_HCURSOR) every time Servo's
            // notify_cursor_changed delegate fires) and apply it explicitly,
            // then return TRUE so Win32 doesn't override it. Returning 1
            // without the SetCursor call (the v0.4.13 path) left the cursor
            // stuck on whatever was there at startup, defeating the whole
            // point of the class-cursor override.
            WM_SETCURSOR => {
                let h = GetClassLongPtrW(hwnd, GCLP_HCURSOR);
                if h != 0 {
                    SetCursor(h as _);
                }
                1
            },
            // Mouse events: repost to the parent with translated coords so
            // tao's WindowProc fires CursorMoved / MouseInput as expected.
            // ALSO: on mouse-down, push keyboard focus back to the parent so
            // Win32 delivers WM_KEYDOWN/WM_CHAR straight to tao's parent
            // WindowProc instead of to this child. (SendMessageW for keyboard
            // messages does NOT work — it bypasses the thread message queue
            // that tao polls via GetMessage, so KeyboardInput never fires.)
            WM_MOUSEMOVE
            | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK
            | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_RBUTTONDBLCLK
            | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MBUTTONDBLCLK
            | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let parent = GetParent(hwnd);
                if !parent.is_null() {
                    let new_lp = translate_lparam(hwnd, parent, lparam);
                    SendMessageW(parent, msg, wparam, new_lp);
                    if matches!(msg,
                        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK
                        | WM_RBUTTONDOWN | WM_RBUTTONDBLCLK
                        | WM_MBUTTONDOWN | WM_MBUTTONDBLCLK
                    ) {
                        SetFocus(parent);
                    }
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn register_class() {
        REGISTERED.call_once(|| unsafe {
            let hinstance = GetModuleHandleW(ptr::null());
            let mut existing: WNDCLASSEXW = std::mem::zeroed();
            existing.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
            if GetClassInfoExW(hinstance, CLASS_NAME.as_ptr(), &mut existing) != 0 {
                return;
            }
            let mut wc: WNDCLASSEXW = std::mem::zeroed();
            wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
            wc.style = CS_HREDRAW | CS_VREDRAW;
            wc.lpfnWndProc = Some(wnd_proc);
            wc.hInstance = hinstance;
            wc.hCursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
            wc.lpszClassName = CLASS_NAME.as_ptr();
            RegisterClassExW(&wc);
        });
    }

    /// Create a child HWND inside `parent_hwnd` at position (x, y) with given size.
    /// Returns the child HWND as isize (0 on failure).
    pub fn create(parent_hwnd: isize, x: i32, y: i32, width: i32, height: i32) -> isize {
        register_class();
        let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
        let style = WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
        unsafe {
            CreateWindowExW(
                0,
                CLASS_NAME.as_ptr(),
                ptr::null(),
                style,
                x,
                y,
                width,
                height,
                parent_hwnd as HWND,
                ptr::null_mut(),
                hinstance,
                ptr::null(),
            ) as isize
        }
    }

    /// Resize/reposition child window.
    pub fn set_bounds(hwnd: isize, x: i32, y: i32, width: i32, height: i32) {
        unsafe {
            SetWindowPos(
                hwnd as HWND,
                ptr::null_mut(),
                x,
                y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

}

// ── Handles wrapper ───────────────────────────────────────────────────────

/// Wraps a raw HWND so we can implement HasWindowHandle / HasDisplayHandle
/// without needing a full tao Window.
struct RawHwnd(isize);

impl HasWindowHandle for RawHwnd {
    fn window_handle(&self) -> Result<WindowHandle<'_>, raw_window_handle::HandleError> {
        let mut h = Win32WindowHandle::new(
            std::num::NonZeroIsize::new(self.0).expect("child HWND is zero"),
        );
        h.hinstance = None; // surfman resolves it internally
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(h)) })
    }
}

impl HasDisplayHandle for RawHwnd {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, raw_window_handle::HandleError> {
        Ok(unsafe {
            DisplayHandle::borrow_raw(RawDisplayHandle::Windows(WindowsDisplayHandle::new()))
        })
    }
}

// ── Delegate ──────────────────────────────────────────────────────────────

struct ServoState {
    needs_paint: Cell<bool>,
    proxy: EventLoopProxy<UserEvent>,
    /// Parent (Aurora) HWND used as the owner for native modal dialogs (file picker etc.).
    parent_hwnd: isize,
    /// `http://127.0.0.1:<port>` of the loopback server, if any. URLs that
    /// start with this prefix are rewritten back to `aurora://<path>` for
    /// display in the toolbar address bar — the user sees the friendly URL
    /// even though Servo is loading the loopback alias.
    aurora_origin: Option<String>,
}

struct AuroraDelegate {
    state: Rc<ServoState>,
    /// Servo child HWND (cached for client_to_screen conversion).
    child_hwnd: isize,
    /// Toolbar physical-pixel offset so we map content coords to window coords.
    #[allow(dead_code)]
    toolbar_phys: u32,
}

impl AuroraDelegate {
    /// Convert Servo content-area coords (relative to the Servo render surface)
    /// to absolute screen coords for popup positioning.
    #[cfg(windows)]
    fn client_to_screen(&self, x: i32, y: i32) -> (i32, i32) {
        use windows_sys::Win32::Foundation::{HWND, POINT};
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        let mut pt = POINT { x, y };
        unsafe {
            ClientToScreen(self.child_hwnd as HWND, &mut pt);
        }
        (pt.x, pt.y)
    }
    #[cfg(not(windows))]
    fn client_to_screen(&self, x: i32, y: i32) -> (i32, i32) {
        (x, y)
    }

    #[cfg(windows)]
    fn handle_simple_dialog(&self, dialog: ServoSimpleDialog) {
        use crate::platform::dialogs::{simple_dialog, SimpleDialogKind, SimpleDialogResult};
        let kind = match &dialog {
            ServoSimpleDialog::Alert(_) => SimpleDialogKind::Alert,
            ServoSimpleDialog::Confirm(_) => SimpleDialogKind::Confirm,
            ServoSimpleDialog::Prompt(_) => SimpleDialogKind::Prompt,
        };
        let message = dialog.message().to_string();
        let result = simple_dialog(self.state.parent_hwnd, kind, &message, None);
        match (kind, result) {
            (SimpleDialogKind::Alert, _) => dialog.confirm(),
            (SimpleDialogKind::Confirm, SimpleDialogResult::Confirmed(true)) => dialog.confirm(),
            (SimpleDialogKind::Confirm, _) => dialog.dismiss(),
            (SimpleDialogKind::Prompt, SimpleDialogResult::Prompted(Some(_))) => dialog.confirm(),
            (SimpleDialogKind::Prompt, _) => dialog.dismiss(),
        }
    }
}

impl WebViewDelegate for AuroraDelegate {
    fn notify_new_frame_ready(&self, _webview: WebView) {
        // Throttled logging — first 5 frames only, otherwise this fills the log fast.
        let n = FRAME_LOG_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if n < 5 {
            slog(&format!("notify_new_frame_ready (#{n}) — needs_paint = true"));
        }
        self.state.needs_paint.set(true);
        let _ = self.state.proxy.send_event(UserEvent::ServoWake);
    }

    fn notify_page_title_changed(&self, _webview: WebView, title: Option<String>) {
        if let Some(t) = title {
            let _ = self.state.proxy.send_event(UserEvent::UpdateTitle(t));
        }
    }

    fn request_protocol_handler(
        &self,
        _webview: WebView,
        _registration: ProtocolHandlerRegistration,
        request: AllowOrDenyRequest,
    ) {
        // Trust pages to register protocol handlers in this trial environment.
        // A future iteration should pop a real consent dialog (see roadmap).
        request.allow();
    }

    fn request_permission(&self, _webview: WebView, request: PermissionRequest) {
        // Trust-by-default for the test environment so navigator.permissions
        // and getCurrentPosition / Notification.requestPermission etc. complete
        // instead of silently denying. Camera/microphone/bluetooth still need
        // explicit user consent; we deny those for now.
        match request.feature() {
            PermissionFeature::Geolocation
            | PermissionFeature::Notifications
            | PermissionFeature::Push
            | PermissionFeature::PersistentStorage
            | PermissionFeature::BackgroundSync
            | PermissionFeature::DeviceInfo => request.allow(),
            PermissionFeature::Camera
            | PermissionFeature::Microphone
            | PermissionFeature::Speaker
            | PermissionFeature::Bluetooth
            | PermissionFeature::Midi => request.deny(),
        }
    }

    fn show_notification(&self, _webview: WebView, notification: Notification) {
        // Try the proper platform toast (Action Center on Windows, Notification
        // Center on macOS, libnotify on Linux) via notify-rust. If that fails
        // for any reason — most commonly because the calling exe is not
        // registered with the system as a notification source — fall back to a
        // modal MessageBox so the page's notification at least surfaces.
        let mut n = notify_rust::Notification::new();
        n.summary(&notification.title);
        n.body(&notification.body);
        if !notification.tag.is_empty() {
            // notify-rust uses the appname as tag-equivalent on Windows toast.
            n.appname(&notification.tag);
        }
        if let Err(_) = n.show() {
            #[cfg(windows)]
            {
                use windows_sys::Win32::Foundation::HWND;
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    MessageBoxW, MB_ICONINFORMATION, MB_OK,
                };
                let title: Vec<u16> = notification
                    .title
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let body: Vec<u16> = notification
                    .body
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                unsafe {
                    MessageBoxW(
                        self.state.parent_hwnd as HWND,
                        body.as_ptr(),
                        title.as_ptr(),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
        }
    }

    fn notify_cursor_changed(&self, _webview: WebView, cursor: ServoCursor) {
        let mapped = map_servo_cursor(cursor);
        let _ = self.state.proxy.send_event(UserEvent::SetCursor(mapped));
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        match status {
            LoadStatus::Started => {
                let _ = self.state.proxy.send_event(UserEvent::LoadStart);
            }
            LoadStatus::Complete => {
                let _ = self.state.proxy.send_event(UserEvent::LoadEnd);
                if let Some(url) = webview.url() {
                    let url_s = url.to_string();
                    // Rewrite loopback http://127.0.0.1:<port>/<path> back to
                    // aurora://<path> for the toolbar so the user sees the
                    // friendly internal URL.
                    let display_url = match self.state.aurora_origin.as_deref() {
                        Some(origin) if url_s.starts_with(origin) => {
                            let rest = url_s[origin.len()..]
                                .trim_start_matches('/')
                                .trim_end_matches('/');
                            let path = if rest.is_empty() { "newtab" } else { rest };
                            format!("aurora://{}", path)
                        }
                        _ => url_s.clone(),
                    };
                    let _ = self
                        .state
                        .proxy
                        .send_event(UserEvent::UpdateUrl(display_url));
                    // Push history (helper skips aurora:// and data: URLs internally)
                    let title = webview.page_title().unwrap_or_default();
                    crate::pages::history::push_history_entry(&title, &url_s);
                }
            }
            _ => {}
        }
    }

    fn show_embedder_control(&self, _webview: WebView, control: EmbedderControl) {
        match control {
            EmbedderControl::FilePicker(mut picker) => {
                #[cfg(windows)]
                {
                    // Servo's FilterPattern is a single bare extension ("png", "jpg", etc).
                    // Group them all into one filter row so the user sees "Allowed types".
                    let exts: Vec<String> =
                        picker.filter_patterns().iter().map(|p| p.0.clone()).collect();
                    let filters = if exts.is_empty() {
                        vec![]
                    } else {
                        vec![crate::platform::dialogs::FileFilter {
                            description: format!("Allowed ({})", exts.join(", ")),
                            extensions: exts,
                        }]
                    };
                    let multi = picker.allow_select_multiple();
                    match crate::platform::dialogs::open_file_dialog(self.state.parent_hwnd, multi, &filters)
                    {
                        Some(paths) => {
                            picker.select(&paths);
                            picker.submit();
                        }
                        None => picker.dismiss(),
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = picker;
                }
            }
            EmbedderControl::SelectElement(mut select) => {
                #[cfg(windows)]
                {
                    // Build a Win32 popup menu mirroring the <select>'s <option>/<optgroup>s.
                    let selected: std::collections::HashSet<usize> =
                        select.selected_options().into_iter().collect();
                    let items: Vec<crate::platform::dialogs::PopupItem> = select
                        .options()
                        .iter()
                        .map(|opt_or_grp| match opt_or_grp {
                            SelectElementOptionOrOptgroup::Option(o) => {
                                crate::platform::dialogs::PopupItem::Item {
                                    id: o.id as u32,
                                    label: o.label.clone(),
                                    checked: selected.contains(&o.id),
                                    disabled: o.is_disabled,
                                }
                            }
                            SelectElementOptionOrOptgroup::Optgroup { label, options } => {
                                crate::platform::dialogs::PopupItem::Group {
                                    label: label.clone(),
                                    items: options
                                        .iter()
                                        .map(|o| crate::platform::dialogs::PopupItem::Item {
                                            id: o.id as u32,
                                            label: o.label.clone(),
                                            checked: selected.contains(&o.id),
                                            disabled: o.is_disabled,
                                        })
                                        .collect(),
                                }
                            }
                        })
                        .collect();

                    // Anchor at the bottom-left corner of the <select>, in screen coords.
                    // Servo gives device pixels relative to the webview.
                    let pos = select.position();
                    let (sx, sy) = self.client_to_screen(pos.min.x, pos.max.y);

                    match crate::platform::dialogs::popup_menu(self.state.parent_hwnd, sx, sy, &items) {
                        Some(id) => {
                            select.select(vec![id as usize]);
                            select.submit();
                        }
                        None => select.submit(), // dismissed -> keep prior selection
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = select;
                }
            }
            EmbedderControl::ColorPicker(mut picker) => {
                #[cfg(windows)]
                {
                    let initial = picker
                        .current_color()
                        .map(|c| (c.red, c.green, c.blue));
                    let chosen = crate::platform::dialogs::pick_color(self.state.parent_hwnd, initial)
                        .map(|(r, g, b)| servo::RgbColor { red: r, green: g, blue: b });
                    picker.select(chosen);
                    picker.submit();
                }
                #[cfg(not(windows))]
                {
                    let _ = picker;
                }
            }
            EmbedderControl::SimpleDialog(dialog) => {
                #[cfg(windows)]
                {
                    self.handle_simple_dialog(dialog);
                }
                #[cfg(not(windows))]
                {
                    let _ = dialog;
                }
            }
            EmbedderControl::ContextMenu(menu) => {
                #[cfg(windows)]
                {
                    // Map Servo's context-menu items to our generic PopupItem,
                    // remembering each Item's id -> action for the response.
                    let mut actions: Vec<ContextMenuAction> = Vec::new();
                    let items: Vec<crate::platform::dialogs::PopupItem> = menu
                        .items()
                        .iter()
                        .map(|it| match it {
                            ServoContextMenuItem::Item {
                                label,
                                action,
                                enabled,
                            } => {
                                let id = actions.len() as u32;
                                actions.push(*action);
                                crate::platform::dialogs::PopupItem::Item {
                                    id,
                                    label: label.clone(),
                                    checked: false,
                                    disabled: !*enabled,
                                }
                            }
                            ServoContextMenuItem::Separator => crate::platform::dialogs::PopupItem::Separator,
                        })
                        .collect();

                    let pos = menu.position();
                    let (sx, sy) = self.client_to_screen(pos.min.x, pos.max.y);

                    match crate::platform::dialogs::popup_menu(self.state.parent_hwnd, sx, sy, &items) {
                        Some(id) if (id as usize) < actions.len() => {
                            menu.select(actions[id as usize]);
                        }
                        _ => menu.dismiss(),
                    }
                }
                #[cfg(not(windows))]
                {
                    menu.dismiss();
                }
            }
            // InputMethod (IME for CJK input) still pending — large platform-specific
            // wire-up. Tracked in project_servo_roadmap.md.
            _ => {}
        }
    }

    fn request_navigation(&self, _webview: WebView, request: NavigationRequest) {
        let url_str = request.url.as_str();
        // Intercept aurora-ipc: scheme — decode and forward as UserEvent
        if let Some(encoded) = url_str.strip_prefix("aurora-ipc:") {
            let decoded = percent_decode(encoded);
            slog(&format!("aurora-ipc intercepted: {decoded}"));
            let _ = self.state.proxy.send_event(UserEvent::AuroraIpc(decoded));
            request.deny();
            return;
        }
        // Intercept aurora:// scheme — forward as Navigate
        if url_str.starts_with("aurora://") {
            let _ = self.state.proxy.send_event(UserEvent::Navigate(url_str.to_string()));
            request.deny();
            return;
        }
        // Allow all other navigation
        request.allow();
    }
}

fn percent_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes: Vec<u8> = s.bytes().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i+1]), hex_val(bytes[i+2])) {
                out.push((h << 4 | l) as char);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// Counts notify_new_frame_ready calls so we only log the first few.
static FRAME_LOG_COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Override the cursor of the Servo child HWND's window class so the OS
/// stops resetting it to the STATIC class default whenever the mouse enters
/// the child. Without this, tao's set_cursor_icon on the parent gets
/// overridden the moment Win32 sends WM_SETCURSOR to the child.
#[cfg(windows)]
pub fn set_child_window_cursor(child_hwnd: isize, cursor: Option<tao::window::CursorIcon>) {
    use std::ptr;
    use tao::window::CursorIcon;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        LoadCursorW, SetClassLongPtrW, SetCursor, GCLP_HCURSOR, IDC_APPSTARTING, IDC_ARROW,
        IDC_CROSS, IDC_HAND, IDC_HELP, IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
        IDC_SIZENWSE, IDC_SIZEWE, IDC_WAIT,
    };

    // Map tao::CursorIcon to a Win32 IDC_* system cursor id.
    // Win32 only ships ~14 system cursors; many CSS cursors collapse to similar ones.
    let idc: *const u16 = match cursor {
        None => return, // hidden cursor handled at the parent-window level
        Some(c) => match c {
            CursorIcon::Default | CursorIcon::Arrow => IDC_ARROW,
            CursorIcon::Hand | CursorIcon::Grab | CursorIcon::Grabbing => IDC_HAND,
            CursorIcon::Text | CursorIcon::VerticalText => IDC_IBEAM,
            CursorIcon::Crosshair | CursorIcon::Cell => IDC_CROSS,
            CursorIcon::Wait => IDC_WAIT,
            CursorIcon::Progress => IDC_APPSTARTING,
            CursorIcon::Help => IDC_HELP,
            CursorIcon::NotAllowed | CursorIcon::NoDrop => IDC_NO,
            CursorIcon::Move | CursorIcon::AllScroll => IDC_SIZEALL,
            CursorIcon::EResize
            | CursorIcon::WResize
            | CursorIcon::EwResize
            | CursorIcon::ColResize => IDC_SIZEWE,
            CursorIcon::NResize
            | CursorIcon::SResize
            | CursorIcon::NsResize
            | CursorIcon::RowResize => IDC_SIZENS,
            CursorIcon::NeResize | CursorIcon::SwResize | CursorIcon::NeswResize => IDC_SIZENESW,
            CursorIcon::NwResize | CursorIcon::SeResize | CursorIcon::NwseResize => IDC_SIZENWSE,
            // Best-effort mappings for cursors with no direct Win32 equivalent.
            CursorIcon::Alias | CursorIcon::Copy | CursorIcon::ContextMenu => IDC_ARROW,
            CursorIcon::ZoomIn | CursorIcon::ZoomOut => IDC_CROSS,
            _ => IDC_ARROW,
        },
    };

    unsafe {
        let hcursor = LoadCursorW(ptr::null_mut(), idc);
        if hcursor.is_null() {
            return;
        }
        // Persist on the window class so subsequent WM_SETCURSOR on the child returns this.
        SetClassLongPtrW(child_hwnd as HWND, GCLP_HCURSOR, hcursor as isize);
        // Also force-set right now, since the mouse may already be inside the child.
        SetCursor(hcursor);
    }
}

/// Map Servo's CSS-derived cursor to tao's window CursorIcon, which tao forwards
/// to the platform (Win32 SetCursor / Cocoa NSCursor / GTK). Returns None to
/// request a hidden cursor (Cursor::None).
fn map_servo_cursor(cursor: ServoCursor) -> Option<tao::window::CursorIcon> {
    use tao::window::CursorIcon;
    Some(match cursor {
        ServoCursor::None => return None,
        ServoCursor::Default => CursorIcon::Default,
        ServoCursor::Pointer => CursorIcon::Hand,
        ServoCursor::ContextMenu => CursorIcon::ContextMenu,
        ServoCursor::Help => CursorIcon::Help,
        ServoCursor::Progress => CursorIcon::Progress,
        ServoCursor::Wait => CursorIcon::Wait,
        ServoCursor::Cell => CursorIcon::Cell,
        ServoCursor::Crosshair => CursorIcon::Crosshair,
        ServoCursor::Text => CursorIcon::Text,
        ServoCursor::VerticalText => CursorIcon::VerticalText,
        ServoCursor::Alias => CursorIcon::Alias,
        ServoCursor::Copy => CursorIcon::Copy,
        ServoCursor::Move => CursorIcon::Move,
        ServoCursor::NoDrop => CursorIcon::NoDrop,
        ServoCursor::NotAllowed => CursorIcon::NotAllowed,
        ServoCursor::Grab => CursorIcon::Grab,
        ServoCursor::Grabbing => CursorIcon::Grabbing,
        ServoCursor::EResize => CursorIcon::EResize,
        ServoCursor::NResize => CursorIcon::NResize,
        ServoCursor::NeResize => CursorIcon::NeResize,
        ServoCursor::NwResize => CursorIcon::NwResize,
        ServoCursor::SResize => CursorIcon::SResize,
        ServoCursor::SeResize => CursorIcon::SeResize,
        ServoCursor::SwResize => CursorIcon::SwResize,
        ServoCursor::WResize => CursorIcon::WResize,
        ServoCursor::EwResize => CursorIcon::EwResize,
        ServoCursor::NsResize => CursorIcon::NsResize,
        ServoCursor::NeswResize => CursorIcon::NeswResize,
        ServoCursor::NwseResize => CursorIcon::NwseResize,
        ServoCursor::ColResize => CursorIcon::ColResize,
        ServoCursor::RowResize => CursorIcon::RowResize,
        ServoCursor::AllScroll => CursorIcon::AllScroll,
        ServoCursor::ZoomIn => CursorIcon::ZoomIn,
        ServoCursor::ZoomOut => CursorIcon::ZoomOut,
    })
}

fn slog(msg: &str) {
    use std::io::Write;
    let path = crate::config::exe_dir().join("servo_log.txt");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[servo] {msg}");
    }
}

// ── EventLoopWaker ────────────────────────────────────────────────────────

struct TaoWaker(Arc<Mutex<EventLoopProxy<UserEvent>>>);

impl EventLoopWaker for TaoWaker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(TaoWaker(Arc::clone(&self.0)))
    }
    fn wake(&self) {
        let _ = self.0.lock().unwrap().send_event(UserEvent::ServoWake);
    }
}

// ── ServoView ─────────────────────────────────────────────────────────────

/// Embedded Servo instance — renders web content into a child HWND below Aurora's toolbar.
pub struct ServoView {
    pub servo: servo::Servo,
    pub webview: servo::WebView,
    pub rendering_context: Rc<WindowRenderingContext>,
    pub toolbar_height_phys: u32,
    child_hwnd: isize,
    parent_hwnd: isize,
    state: Rc<ServoState>,
}

impl ServoView {
    /// Create a Servo instance for the content area.
    /// `win_width` / `win_height` are the **physical** pixel dimensions of the tao window.
    /// `toolbar_height_phys` is the **physical** pixel height of the toolbar area.
    pub fn new(
        window: &Window,
        proxy: EventLoopProxy<UserEvent>,
        win_width: u32,
        win_height: u32,
        toolbar_height_phys: u32,
        initial_url: &str,
        scale_factor: f64,
        aurora_origin: Option<String>,
    ) -> Result<Self, String> {
        // Get the parent HWND from tao
        let parent_hwnd = {
            let wh = window
                .window_handle()
                .map_err(|e| format!("window_handle: {e}"))?;
            match wh.as_raw() {
                RawWindowHandle::Win32(h) => h.hwnd.get(),
                _ => return Err("Not a Win32 window".to_string()),
            }
        };

        let content_h = win_height.saturating_sub(toolbar_height_phys).max(1);

        // Create child HWND positioned below the toolbar
        let child_hwnd = child_window::create(
            parent_hwnd,
            0,
            toolbar_height_phys as i32,
            win_width as i32,
            content_h as i32,
        );
        if child_hwnd == 0 {
            return Err("Failed to create child HWND".to_string());
        }

        let raw_hwnd = RawHwnd(child_hwnd);
        let size = PhysicalSize::new(win_width.max(1), content_h);

        let rendering_context = Rc::new(
            WindowRenderingContext::new(
                raw_hwnd.display_handle().unwrap(),
                raw_hwnd.window_handle().unwrap(),
                size,
            )
            .map_err(|e| format!("WindowRenderingContext: {e:?}"))?,
        );

        let _ = rendering_context.make_current();

        let state = Rc::new(ServoState {
            needs_paint: Cell::new(false),
            proxy: proxy.clone(),
            parent_hwnd,
            aurora_origin,
        });

        let waker: Box<dyn EventLoopWaker> = Box::new(TaoWaker(Arc::new(Mutex::new(proxy))));

        // Turn on Web platform features that Servo gates behind preferences.
        // Each one is a small but visible win in aurora://test:
        // - dom_notification_enabled       -> window.Notification constructor
        // - dom_intersection_observer_enabled -> IntersectionObserver
        // - dom_indexeddb_enabled          -> indexedDB.open() works
        // - dom_serviceworker_enabled      -> navigator.serviceWorker
        // - dom_async_clipboard_enabled    -> navigator.clipboard.writeText/readText
        // - dom_geolocation_enabled        -> navigator.geolocation
        // - dom_offscreen_canvas_enabled   -> OffscreenCanvas (cheap to enable)
        let mut prefs = servo::Preferences::default();
        prefs.dom_notification_enabled = true;
        prefs.dom_intersection_observer_enabled = true;
        prefs.dom_indexeddb_enabled = true;
        prefs.dom_serviceworker_enabled = true;
        prefs.dom_async_clipboard_enabled = true;
        prefs.dom_geolocation_enabled = true;
        prefs.dom_offscreen_canvas_enabled = true;
        prefs.dom_webgl2_enabled = true;
        prefs.dom_navigator_protocol_handlers_enabled = true;

        // ── Second wave (v0.4.5): more pref-gated APIs that are implemented
        // in Servo but default-off. Each one matters for some popular site
        // category, listed in comments.
        // - adoptedStyleSheets: Lit / design-system libs build CSS once and
        //   share across shadow roots. Without this they hit a slow path or
        //   blow up.
        prefs.dom_adoptedstylesheet_enabled = true;
        // - canvas.captureStream(): live MediaStream from a <canvas>, used by
        //   recording / streaming demos.
        prefs.dom_canvas_capture_enabled = true;
        // - composition events: required for IME (CJK input) round-tripping.
        prefs.dom_composition_event_enabled = true;
        // - CookieStore: modern async cookie API, replaces document.cookie
        //   for SPA frameworks.
        prefs.dom_cookiestore_enabled = true;
        // - Credential Management: navigator.credentials, password autofill
        //   discovery, federated sign-in.
        prefs.dom_credential_management_enabled = true;
        // - document.execCommand: legacy but still everywhere (rich-text
        //   editors, copy buttons that pre-date navigator.clipboard).
        prefs.dom_exec_command_enabled = true;
        // - CSS Font Loading API (FontFace, document.fonts): fontkit /
        //   variable-font sites need this.
        prefs.dom_fontface_enabled = true;
        // - Permissions API: navigator.permissions.query() for camera /
        //   notification / geolocation status reads.
        prefs.dom_permissions_enabled = true;
        // - VisualViewport: window.visualViewport, used by virtual-keyboard
        //   aware mobile-style layouts.
        prefs.dom_visual_viewport_enabled = true;
        // - WebVTT: <track kind="subtitles"> on <video>.
        prefs.dom_webvtt_enabled = true;
        // - WebGPU: deferred. Enabling dom_webgpu_enabled without a working
        //   wgpu backend on the platform appears to break portal rendering
        //   (user reported empty newtab page after enabling). Re-enable
        //   together with a verified Win32 wgpu adapter init.
        // prefs.dom_webgpu_enabled = true;

        // ── Third pref wave (v0.4.11): layout / performance APIs that are
        // implemented in Servo but default-off. All single-line flips.
        // - layout_container_queries: @container CSS, modern responsive design
        prefs.layout_container_queries_enabled = true;
        // - layout_grid: CSS Grid (display: grid). Implemented in Servo via
        //   taffy but default-off; most modern page layouts depend on it.
        prefs.layout_grid_enabled = true;
        // - layout_css_attr: typed attr() in any property (attr(data-x type(<length>)))
        prefs.layout_css_attr_enabled = true;
        // - layout_columns: CSS multi-column layout (column-count, column-width)
        prefs.layout_columns_enabled = true;
        // - layout_writing_mode: vertical-rl, RTL, sideways text — non-Latin
        //   sites need this
        prefs.layout_writing_mode_enabled = true;
        // - layout_variable_fonts: variable font axes (wght, wdth, slnt) —
        //   modern type design
        prefs.layout_variable_fonts_enabled = true;
        // - viewport_meta: <meta name="viewport"> support; mobile-style sites
        //   rely on this for responsive scaling
        prefs.viewport_meta_enabled = true;
        // - largest_contentful_paint: PerformanceObserver entry, used by
        //   analytics/RUM tools to grade page speed
        prefs.largest_contentful_paint_enabled = true;

        // ── Default fonts: pick something that exists on every Windows 10/11
        // install AND covers a wide Unicode range. Without this, Servo's
        // font_default is empty and pages that rely on the UA stylesheet's
        // generic "serif" / "sans-serif" / "monospace" fall back to the first
        // available family — which on Windows is often a Latin-only font, so
        // Cyrillic / Georgian / CJK / Arabic glyphs render as tofu.
        // Segoe UI ships with Windows and DirectWrite chains it to Segoe UI
        // Symbol / Yu Gothic UI / Malgun Gothic etc for missing glyphs, so
        // setting it as the default sans-serif unlocks most non-Latin text.
        #[cfg(windows)]
        {
            prefs.fonts_default = "Segoe UI".to_string();
            prefs.fonts_sans_serif = "Segoe UI".to_string();
            prefs.fonts_serif = "Times New Roman".to_string();
            prefs.fonts_monospace = "Consolas".to_string();
        }

        let servo = ServoBuilder::default()
            .event_loop_waker(waker)
            .preferences(prefs)
            .build();

        let url = ServoUrl::parse(initial_url)
            .unwrap_or_else(|_| ServoUrl::parse("https://www.google.com").unwrap());

        let delegate = Rc::new(AuroraDelegate {
            state: Rc::clone(&state),
            child_hwnd,
            toolbar_phys: toolbar_height_phys,
        });

        let hidpi = Scale::<f32, DeviceIndependentPixel, _>::new(scale_factor as f32);

        let webview = WebViewBuilder::new(
            &servo,
            rendering_context.clone() as Rc<dyn RenderingContext>,
        )
        .url(url.into_url())
        .delegate(delegate)
        .hidpi_scale_factor(hidpi)
        .build();

        webview.focus();
        webview.show();

        slog(&format!("ServoView initialized — child_hwnd={child_hwnd}, size={win_width}x{win_height}, toolbar_h={toolbar_height_phys}, dpr={scale_factor}"));

        Ok(Self {
            servo,
            webview,
            rendering_context,
            toolbar_height_phys,
            child_hwnd,
            parent_hwnd,
            state,
        })
    }

    // ── Tick ──────────────────────────────────────────────────────────────

    /// Spin Servo's event loop once (non-blocking). Call when woken by ServoWake.
    pub fn spin(&self) {
        self.servo.spin_event_loop();
    }

    /// Paint and present only when Servo says a new frame is ready.
    /// Returns true if something was painted.
    pub fn paint_if_needed(&self) -> bool {
        if self.state.needs_paint.get() {
            self.state.needs_paint.set(false);
            let mc = self.rendering_context.make_current();
            if mc.is_err() { slog(&format!("make_current FAILED: {:?}", mc)); }
            self.webview.paint();
            self.rendering_context.present();
            self.bring_to_front();
            true
        } else {
            false
        }
    }

    /// Order child HWNDs: Servo below toolbar, toolbar on top.
    /// Strategy: put Servo at HWND_BOTTOM first, then put all other child windows
    /// (wry toolbar) above Servo so toolbar remains visible AND receives clicks.
    /// Called every paint because Servo's swap_buffers occasionally re-asserts
    /// its HWND to the top via the GL driver — without this the toolbar buttons
    /// stop receiving clicks on whichever frame Servo wins the z-fight.
    fn bring_to_front(&self) {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::HWND;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetWindow, SetWindowPos,
                SWP_NOMOVE, SWP_NOSIZE, SWP_NOACTIVATE, SWP_NOREDRAW,
                GW_CHILD, GW_HWNDNEXT,
            };

            // SWP_NOREDRAW prevents the toolbar HWND from being marked dirty by
            // the z-shuffle itself — without it the per-tab × buttons flicker
            // because tao re-paints the toolbar's non-client area on every shuffle.
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW;

            const HWND_BOTTOM: HWND = 1isize as _;
            SetWindowPos(self.child_hwnd as HWND, HWND_BOTTOM, 0, 0, 0, 0, flags);

            const HWND_TOP: HWND = 0isize as _;
            let mut sibling = GetWindow(self.parent_hwnd as HWND, GW_CHILD);
            let mut count = 0;
            while sibling != 0 as _ {
                count += 1;
                if sibling as isize != self.child_hwnd {
                    SetWindowPos(sibling, HWND_TOP, 0, 0, 0, 0, flags);
                }
                sibling = GetWindow(sibling, GW_HWNDNEXT);
            }
            static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 3 {
                slog(&format!("bring_to_front: child count={count}, servo_hwnd={}", self.child_hwnd));
            }
        }
    }

    /// Returns the Win32 child HWND that hosts the Servo render surface.
    /// Used by the embedder to override the child window's class cursor so
    /// CSS cursor changes survive WM_SETCURSOR routing.
    pub fn child_hwnd(&self) -> isize {
        self.child_hwnd
    }

    /// Force-exit the process immediately. Used on window close to avoid
    /// hanging in ServoInner::drop() which spins the event loop synchronously.
    pub fn force_exit() -> ! {
        std::process::exit(0);
    }

    // ── Resize ────────────────────────────────────────────────────────────

    pub fn resize(&self, win_width: u32, win_height: u32) {
        let content_h = win_height.saturating_sub(self.toolbar_height_phys).max(1);
        child_window::set_bounds(
            self.child_hwnd,
            0,
            self.toolbar_height_phys as i32,
            win_width as i32,
            content_h as i32,
        );
        self.webview
            .resize(PhysicalSize::new(win_width.max(1), content_h));
    }

    pub fn set_scale_factor(&self, scale_factor: f64) {
        let hidpi = Scale::<f32, DeviceIndependentPixel, _>::new(scale_factor as f32);
        self.webview.set_hidpi_scale_factor(hidpi);
    }

    // ── Navigation ────────────────────────────────────────────────────────

    pub fn navigate(&self, url: &str) {
        if let Ok(parsed) = ServoUrl::parse(url) {
            self.webview.load(parsed.into_url());
        }
    }

    /// Load raw HTML into Servo via a data: URL.
    pub fn load_html(&self, html: &str) {
        let encoded = base64_encode(html.as_bytes());
        let data_url = format!("data:text/html;base64,{}", encoded);
        if let Ok(parsed) = ServoUrl::parse(&data_url) {
            self.webview.load(parsed.into_url());
        }
    }

    pub fn go_back(&self) {
        if self.webview.can_go_back() {
            self.webview.go_back(1);
        }
    }

    pub fn go_forward(&self) {
        if self.webview.can_go_forward() {
            self.webview.go_forward(1);
        }
    }

    pub fn reload(&self) {
        self.webview.reload();
    }

    /// Run JavaScript in the active page. Result is dropped — fire-and-forget.
    pub fn run_js(&self, script: &str) {
        self.webview.evaluate_javascript(script.to_string(), |_| {});
    }

    /// Pinch-zoom by a delta around the viewport center. Servo clamps to [1.0, 10.0].
    pub fn adjust_zoom(&self, delta: f32) {
        let center = DevicePoint::new(0.0, 0.0);
        self.webview.adjust_pinch_zoom(delta, center);
    }

    /// Reset pinch-zoom to 1.0 by calling adjust with the inverse of current zoom.
    pub fn reset_zoom(&self) {
        let cur = self.webview.pinch_zoom();
        if (cur - 1.0).abs() > f32::EPSILON {
            self.adjust_zoom(1.0 / cur);
        }
    }

    // ── Input helpers ─────────────────────────────────────────────────────

    /// Convert full-window physical coords to child-window-relative coords.
    /// The child window starts at toolbar_height_phys, so subtract that from y.
    fn content_point(x: f64, y: f64, toolbar_h: u32) -> Option<WebViewPoint> {
        let wy = y - toolbar_h as f64;
        if wy < 0.0 {
            return None;
        }
        Some(WebViewPoint::Device(DevicePoint::new(x as f32, wy as f32)))
    }

    // ── Mouse ─────────────────────────────────────────────────────────────

    pub fn on_mouse_move(&self, x: f64, y: f64) {
        if let Some(point) = Self::content_point(x, y, self.toolbar_height_phys) {
            self.webview
                .notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(point)));
        }
    }

    pub fn on_mouse_button(&self, x: f64, y: f64, button: tao::event::MouseButton, pressed: bool) {
        if let Some(point) = Self::content_point(x, y, self.toolbar_height_phys) {
            let btn = match button {
                tao::event::MouseButton::Left => ServoMouseButton::Left,
                tao::event::MouseButton::Right => ServoMouseButton::Right,
                tao::event::MouseButton::Middle => ServoMouseButton::Middle,
                tao::event::MouseButton::Other(n) => ServoMouseButton::Other(n),
                _ => ServoMouseButton::Other(0),
            };
            let action = if pressed {
                MouseButtonAction::Down
            } else {
                MouseButtonAction::Up
            };
            // Re-focus the webview on every click so Servo treats subsequent
            // keystrokes as targeting the focused element (e.g. <input>s).
            // Without this, focus migrates to the child HWND but Servo's
            // internal "is the webview focused?" flag stays false.
            if pressed {
                self.webview.focus();
            }
            self.webview
                .notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                    action, btn, point,
                )));
        }
    }

    pub fn on_scroll(&self, x: f64, y: f64, dx: f64, dy: f64) {
        if let Some(point) = Self::content_point(x, y, self.toolbar_height_phys) {
            let delta = WheelDelta {
                x: dx,
                y: dy,
                z: 0.0,
                mode: WheelMode::DeltaPixel,
            };
            self.webview
                .notify_input_event(InputEvent::Wheel(WheelEvent::new(delta, point)));
        }
    }

    // ── Keyboard ──────────────────────────────────────────────────────────

    pub fn on_key(&self, key_event: keyboard_types::KeyboardEvent) {
        self.webview
            .notify_input_event(InputEvent::Keyboard(ServoKeyboardEvent::new(key_event)));
    }

    // ── Queries ───────────────────────────────────────────────────────────

    pub fn current_url(&self) -> Option<String> {
        self.webview.url().map(|u| u.to_string())
    }

    pub fn title(&self) -> Option<String> {
        self.webview.page_title()
    }
}
