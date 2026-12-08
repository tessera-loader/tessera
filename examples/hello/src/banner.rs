//! A banner at the top of the game's window for a few seconds: a window of its own, on top,
//! that clicks go through. It reads nothing of the game and changes nothing in it, so it works
//! with any game shown in a window or borderless (not over an exclusive full screen).

use std::time::{Duration, Instant};

use tessera_sdk::modkit::Mod;
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, SelectObject, SetBkMode, SetTextColor, SetWindowRgn, DT_CENTER,
    DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetClassNameW, GetWindowLongPtrW, GetWindowTextW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, PeekMessageW,
    RegisterClassW, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA, GW_OWNER, GetWindow, HWND_TOPMOST, LWA_ALPHA, MSG,
    PM_REMOVE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNOACTIVATE, WM_PAINT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};

const WIDTH: i32 = 560;
const HEIGHT: i32 = 56;
const SHOWN: Duration = Duration::from_secs(6);
const FADE: f32 = 0.35;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn text_of(hwnd: HWND, class: bool) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { if class { GetClassNameW(hwnd, buf.as_mut_ptr(), 256) } else { GetWindowTextW(hwnd, buf.as_mut_ptr(), 256) } };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The game's main window: the largest visible one of this process that has no owner, the
/// windows of the game's own tools left out (a game started with -tools opens some).
fn game_window() -> Option<(HWND, RECT)> {
    struct Found {
        pid: u32,
        best: Option<(HWND, RECT, i64)>,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        let found = &mut *(data as *mut Found);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != found.pid || IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return 1;
        }
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut r) == 0 {
            return 1;
        }
        let title = text_of(hwnd, false).to_ascii_lowercase();
        if title.is_empty() || title.contains("tools") || title.contains("console") || title.contains("tessera") {
            return 1;
        }
        let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
        if area > 200 * 200 && found.best.as_ref().is_none_or(|b| area > b.2) {
            found.best = Some((hwnd, r, area));
        }
        1
    }
    let mut found = Found { pid: unsafe { GetCurrentProcessId() }, best: None };
    unsafe { EnumWindows(Some(each), &mut found as *mut Found as LPARAM) };
    found.best.map(|(h, r, _)| (h, r))
}

unsafe extern "system" fn paint(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != WM_PAINT {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let text = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Vec<u16>;
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut r = RECT { left: 0, top: 0, right: WIDTH, bottom: HEIGHT };
    // Colors are 0x00BBGGRR.
    let back = CreateSolidBrush(0x00_2a_1c_1c);
    FillRect(dc, &r, back);
    DeleteObject(back);
    let edge = CreateSolidBrush(0x00_f0_8c_8b);
    FillRect(dc, &RECT { left: 0, top: 0, right: 5, bottom: HEIGHT }, edge);
    DeleteObject(edge);
    let font = CreateFontW(22, 0, 0, 0, 600, 0, 0, 0, 0, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
    let old = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, 0x00_f4_f0_ee);
    r.left = 8;
    if !text.is_null() {
        let mut t = (*text).clone();
        DrawTextW(dc, t.as_mut_ptr(), -1, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
    SelectObject(dc, old);
    DeleteObject(font);
    EndPaint(hwnd, &ps);
    0
}

/// Waits for the game's window (the mod loads before it is there), then shows `text` over it.
pub fn show(m: &'static Mod, text: String) {
    let until = Instant::now() + Duration::from_secs(120);
    let (game, rect) = loop {
        if m.stopping() || Instant::now() > until {
            return;
        }
        if let Some(found) = game_window() {
            break found;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    // The game has a window: give it a moment to settle (size, full screen).
    std::thread::sleep(Duration::from_millis(1500));
    let rect = game_window().filter(|g| g.0 == game).map(|g| g.1).unwrap_or(rect);
    m.log(format!(
        "banner over « {} » ({}), at {},{} {}x{}",
        text_of(game, false),
        text_of(game, true),
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top
    ));
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide("TesseraHelloBanner");
        let wc = WNDCLASSW { lpfnWndProc: Some(paint), hInstance: instance, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&wc);
        let x = rect.left + ((rect.right - rect.left) - WIDTH) / 2;
        let y = rect.top + 48;
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            wide("Tessera").as_ptr(),
            WS_POPUP,
            x,
            y,
            WIDTH,
            HEIGHT,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            m.log("banner: the window could not be made");
            return;
        }
        let text: Box<Vec<u16>> = Box::new(wide(&text));
        let text = Box::into_raw(text);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, text as isize);
        SetWindowRgn(hwnd, CreateRoundRectRgn(0, 0, WIDTH + 1, HEIGHT + 1, 18, 18), 1);
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        let start = Instant::now();
        let total = SHOWN.as_secs_f32();
        loop {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let t = start.elapsed().as_secs_f32();
            if t >= total || m.stopping() {
                break;
            }
            // Fades in, stays, fades out.
            let a = (t / FADE).min((total - t) / FADE).clamp(0.0, 1.0);
            SetLayeredWindowAttributes(hwnd, 0, (a * 235.0) as u8, LWA_ALPHA);
            std::thread::sleep(Duration::from_millis(16));
        }
        DestroyWindow(hwnd);
        drop(Box::from_raw(text));
    }
}
