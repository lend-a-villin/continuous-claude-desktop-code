// The "Name accounts" window: one text box per account.
//   - Windows: a plain Win32 window on its own thread
//   - macOS: osascript dialogs (pick an account, type its name)
//   - Linux: a GTK dialog (the tray already uses GTK)
// `save` gets (account ID, name) pairs when the user saves; nothing is called on cancel.

pub struct Texts {
    pub title: String,
    pub hint: String,
    pub save: String,
    pub cancel: String,
    /// right-to-left language (Arabic); only the Windows window needs to be told
    #[cfg_attr(not(windows), allow(dead_code))]
    pub rtl: bool,
}

#[derive(Clone)]
pub struct Row {
    pub account: String,
    pub label: String,
    pub name: String,
    /// the account signed in now: its label is bold (macOS lists cannot do that)
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub current: bool,
}

pub type Names = Vec<(String, String)>;

#[cfg(windows)]
pub fn open(texts: Texts, rows: Vec<Row>, save: impl Fn(Names) + Send + 'static) {
    std::thread::spawn(move || {
        if let Some(names) = win::ask(&texts, &rows) {
            save(names);
        }
    });
}

#[cfg(windows)]
mod win {
    use super::{Names, Row, Texts};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateFontIndirectW, DeleteObject, GetMonitorInfoW, MapWindowPoints, MonitorFromPoint, UpdateWindow, COLOR_BTNFACE, MONITORINFO,
        MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Controls::SetScrollInfo;
    use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub const CLASS: &str = "CCDC.Names";
    const LIST_CLASS: &str = "CCDC.NamesList";
    pub const LIST: i32 = 50;
    pub const FIRST_EDIT: i32 = 100;
    // sizes at 100% display scaling
    const PAD: i32 = 16;
    const LABEL_W: i32 = 290;
    const EDIT_W: i32 = 210;
    const ROW_H: i32 = 34;
    const HINT_H: i32 = 40;
    const BUTTON_W: i32 = 100;
    const BAR_W: i32 = 28; // room for the scroll bar
    const AROUND_H: i32 = PAD + HINT_H + 8 + 30 + PAD + 40; // everything but the list; 40 = title bar and borders
    const MAX_SCREEN_PERCENT: i32 = 80; // the window grows to this part of the screen height, then the list scrolls
    const MAX_NAME: usize = 60;
    static OPEN: AtomicBool = AtomicBool::new(false);

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    // Save and Cancel end the message loop; `ask` then reads the text boxes and destroys the window.
    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND if (w & 0xffff) as i32 == IDOK => PostQuitMessage(1),
            WM_COMMAND if (w & 0xffff) as i32 == IDCANCEL => PostQuitMessage(0),
            WM_CLOSE => PostQuitMessage(0),
            // the wheel also scrolls the list while a button has the focus
            WM_MOUSEWHEEL => return SendMessageW(GetDlgItem(hwnd, LIST), msg, w, l),
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }

    unsafe fn scroll_info(list: HWND) -> SCROLLINFO {
        let mut si: SCROLLINFO = std::mem::zeroed();
        si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
        si.fMask = SIF_ALL;
        GetScrollInfo(list, SB_VERT, &mut si);
        si
    }

    unsafe fn scroll_to(list: HWND, pos: i32) {
        let mut si = scroll_info(list);
        let old = si.nPos;
        si.fMask = SIF_POS;
        si.nPos = pos.clamp(0, (si.nMax + 1 - si.nPage as i32).max(0));
        if si.nPos != old {
            SetScrollInfo(list, SB_VERT, &si, 1);
            let flags = SW_SCROLLCHILDREN | SW_INVALIDATE | SW_ERASE;
            ScrollWindowEx(list, 0, old - si.nPos, null(), null(), null_mut(), null_mut(), flags);
            UpdateWindow(list);
        }
    }

    // The accounts: a panel that scrolls with the bar, the wheel, and to the text box that gets the focus (Tab).
    unsafe extern "system" fn list_proc(list: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match msg {
            WM_VSCROLL => {
                let si = scroll_info(list);
                let page = si.nPage as i32;
                let line = ROW_H * GetDpiForWindow(list).max(96) as i32 / 96;
                scroll_to(
                    list,
                    match (w & 0xffff) as i32 {
                        SB_LINEUP => si.nPos - line,
                        SB_LINEDOWN => si.nPos + line,
                        SB_PAGEUP => si.nPos - page,
                        SB_PAGEDOWN => si.nPos + page,
                        SB_THUMBTRACK | SB_THUMBPOSITION => si.nTrackPos,
                        SB_TOP => 0,
                        SB_BOTTOM => si.nMax,
                        _ => si.nPos,
                    },
                );
            }
            WM_MOUSEWHEEL => {
                let si = scroll_info(list);
                let notches = ((w >> 16) & 0xffff) as u16 as i16 as i32; // 120 = one notch
                scroll_to(list, si.nPos - notches * (si.nPage as i32 / 4) / 120);
            }
            WM_COMMAND if ((w >> 16) & 0xffff) as u32 == EN_SETFOCUS => {
                let mut r: RECT = std::mem::zeroed();
                let mut view: RECT = std::mem::zeroed();
                GetWindowRect(l as HWND, &mut r);
                MapWindowPoints(null_mut(), list, &mut r as *mut RECT as *mut POINT, 2);
                GetClientRect(list, &mut view);
                let pos = scroll_info(list).nPos;
                if r.top < 0 {
                    scroll_to(list, pos + r.top);
                } else if r.bottom > view.bottom {
                    scroll_to(list, pos + r.bottom - view.bottom);
                }
            }
            _ => return DefWindowProcW(list, msg, w, l),
        }
        0
    }

    /// Shows the window and waits; None = cancelled, or already open (that one comes to the front).
    pub fn ask(texts: &Texts, rows: &[Row]) -> Option<Names> {
        if OPEN.swap(true, Ordering::SeqCst) {
            unsafe {
                let hwnd = FindWindowW(wide(CLASS).as_ptr(), null());
                if !hwnd.is_null() {
                    SetForegroundWindow(hwnd);
                }
            }
            return None;
        }
        let names = unsafe { show(texts, rows) };
        OPEN.store(false, Ordering::SeqCst);
        names
    }

    /// The usable part (no taskbar) of the screen with the pointer, where the menu was.
    unsafe fn work_area() -> RECT {
        let mut pt: POINT = std::mem::zeroed();
        GetCursorPos(&mut pt);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi);
        mi.rcWork
    }

    /// Label width and lines shown at a time (at 100% scaling) for a screen of this many
    /// pixels: high resolutions show more lines, low ones or high scaling fewer.
    fn layout(screen_w: i32, screen_h: i32, dpi: i32, accounts: i32) -> (i32, i32) {
        let (w, h) = (screen_w * 96 / dpi, screen_h * 96 / dpi);
        let label_w = (w - 2 * PAD - EDIT_W - BAR_W - 20).clamp(100, LABEL_W); // 20 = window borders
        let fit = ((h * MAX_SCREEN_PERCENT / 100 - AROUND_H) / ROW_H).max(1);
        (label_w, accounts.min(fit))
    }

    unsafe fn show(texts: &Texts, rows: &[Row]) -> Option<Names> {
        let inst = GetModuleHandleW(null());
        let class = wide(CLASS);
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(proc);
        wc.hInstance = inst;
        wc.hIcon = LoadIconW(inst, 1usize as *const u16); // the program's own icon
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = (COLOR_BTNFACE + 1) as usize as _;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc); // fails harmlessly the second time
        let list_class = wide(LIST_CLASS);
        wc.lpfnWndProc = Some(list_proc);
        wc.lpszClassName = list_class.as_ptr();
        RegisterClassW(&wc);

        let work = work_area();

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let ex = WS_EX_CONTROLPARENT | if texts.rtl { WS_EX_LAYOUTRTL } else { 0 };
        let title = wide(&texts.title);
        let hwnd = CreateWindowExW(
            ex, class.as_ptr(), title.as_ptr(), style, work.left, work.top, 100, 100, null_mut(), null_mut(), inst, null(),
        );
        if hwnd.is_null() {
            crate::core::log("could not open the account names window");
            return None;
        }
        let dpi = GetDpiForWindow(hwnd).max(96);
        let px = |v: i32| v * dpi as i32 / 96;

        let mut ncm: NONCLIENTMETRICSW = std::mem::zeroed();
        ncm.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, ncm.cbSize, &mut ncm as *mut _ as *mut _, 0, dpi);
        let font = CreateFontIndirectW(&ncm.lfMessageFont);
        ncm.lfMessageFont.lfWeight = 700;
        let bold = CreateFontIndirectW(&ncm.lfMessageFont);

        // layout: hint, then the list with a label + text box per account, then buttons
        let (label_w, lines) = layout(work.right - work.left, work.bottom - work.top, dpi as i32, rows.len() as i32);
        let scrolls = rows.len() as i32 > lines;
        let list_w = label_w + EDIT_W + if scrolls { BAR_W } else { 0 };
        let width = PAD + list_w + PAD;
        let buttons_y = PAD + HINT_H + lines * ROW_H + 8;
        let height = buttons_y + 30 + PAD;

        let add = |parent: HWND, class: &str, text: &str, style: u32, ex: u32, id: i32, x: i32, y: i32, w: i32, h: i32| -> HWND {
            let c = CreateWindowExW(
                ex,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                px(x),
                px(y),
                px(w),
                px(h),
                parent,
                id as usize as _,
                inst,
                null(),
            );
            SendMessageW(c, WM_SETFONT, font as usize, 1);
            c
        };
        const SS_NOPREFIX: u32 = 0x80;
        const SS_ENDELLIPSIS: u32 = 0x4000;
        const EM_SETLIMITTEXT: u32 = 0xc5;
        const EM_SETSEL: u32 = 0xb1;
        add(hwnd, "STATIC", &texts.hint, SS_NOPREFIX, 0, -1, PAD, PAD, width - 2 * PAD, HINT_H - 4);
        let bar = if scrolls { WS_VSCROLL } else { 0 };
        let list = add(hwnd, LIST_CLASS, "", bar, WS_EX_CONTROLPARENT, LIST, PAD, PAD + HINT_H, list_w, lines * ROW_H);
        if scrolls {
            let mut si: SCROLLINFO = std::mem::zeroed();
            si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
            si.fMask = SIF_RANGE | SIF_PAGE;
            si.nMax = px(rows.len() as i32 * ROW_H) - 1;
            si.nPage = px(lines * ROW_H) as u32;
            SetScrollInfo(list, SB_VERT, &si, 0);
        }
        let mut edits = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            let y = i as i32 * ROW_H;
            let label = add(list, "STATIC", &r.label, SS_NOPREFIX | SS_ENDELLIPSIS, 0, -1, 0, y + 4, label_w - 8, 20);
            if r.current {
                SendMessageW(label, WM_SETFONT, bold as usize, 1);
            }
            let e = add(
                list,
                "EDIT",
                &r.name,
                WS_TABSTOP | ES_AUTOHSCROLL as u32,
                WS_EX_CLIENTEDGE,
                FIRST_EDIT + i as i32,
                label_w,
                y,
                EDIT_W,
                25,
            );
            SendMessageW(e, EM_SETLIMITTEXT, MAX_NAME, 0);
            edits.push(e);
        }
        let x = width - PAD - 2 * BUTTON_W - 8;
        add(hwnd, "BUTTON", &texts.save, WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, IDOK, x, buttons_y, BUTTON_W, 30);
        add(hwnd, "BUTTON", &texts.cancel, WS_TABSTOP, 0, IDCANCEL, x + BUTTON_W + 8, buttons_y, BUTTON_W, 30);

        let mut r = RECT { left: 0, top: 0, right: px(width), bottom: px(height) };
        AdjustWindowRectExForDpi(&mut r, style, 0, ex, dpi);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let left = work.left + ((work.right - work.left - w) / 2).max(0);
        let top = work.top + ((work.bottom - work.top - h) / 2).max(0);
        SetWindowPos(hwnd, null_mut(), left, top, w, h, SWP_NOZORDER);
        ShowWindow(hwnd, SW_SHOWNORMAL);
        SetForegroundWindow(hwnd);
        if let Some(e) = edits.first() {
            SetFocus(*e);
            SendMessageW(*e, EM_SETSEL, 0, -1);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            // Tab, Enter (save) and Esc (cancel)
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let saved = msg.message == WM_QUIT && msg.wParam == 1;
        let names = saved.then(|| {
            rows.iter()
                .zip(&edits)
                .map(|(r, e)| {
                    let mut buf = [0u16; MAX_NAME + 1];
                    let n = GetWindowTextW(*e, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
                    (r.account.clone(), String::from_utf16_lossy(&buf[..n]).trim().to_string())
                })
                .collect()
        });
        DestroyWindow(hwnd);
        DeleteObject(font as _);
        DeleteObject(bold as _);
        names
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::Duration;

        /// Waits until the window is shown, with every control in it.
        fn wait_for_window() -> HWND {
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(50));
                unsafe {
                    let hwnd = FindWindowW(wide(CLASS).as_ptr(), null());
                    if !hwnd.is_null() && IsWindowVisible(hwnd) != 0 {
                        return hwnd;
                    }
                }
            }
            panic!("the window did not open");
        }

        fn rect(hwnd: HWND) -> RECT {
            unsafe {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut r);
                r
            }
        }

        #[test]
        fn fits_every_screen() {
            // usable screen size in pixels (less a taskbar of 48 at 100%), scaling in percent
            for (w, h) in [(800, 600), (1024, 768), (1366, 768), (1920, 1080), (2560, 1440), (3840, 2160), (1080, 1920), (7680, 4320)] {
                for scale in [100, 125, 150, 175, 200, 250, 300, 400] {
                    if w * 100 / scale < 480 || h * 100 / scale < 400 {
                        continue; // Windows does not offer scaling this large for the screen
                    }
                    let work_h = h - 48 * scale / 100;
                    for n in [1, 5, 12, 60, 300] {
                        let (label_w, lines) = layout(w, work_h, 96 * scale / 100, n);
                        let what = format!("{w}x{h} at {scale}%, {n} accounts: label {label_w}, {lines} lines");
                        let width = (2 * PAD + label_w + EDIT_W + BAR_W + 16) * scale / 100;
                        let height = (AROUND_H + lines * ROW_H) * scale / 100;
                        assert!(width <= w && height <= work_h, "{what}");
                        assert!(lines >= n.min(3) && label_w >= 150, "{what}");
                        // scrolls only when the screen's height is used up
                        assert!(lines == n || (height + ROW_H * scale / 100) * 100 > work_h * (MAX_SCREEN_PERCENT - 2), "{what}");
                    }
                }
            }
            assert_eq!(layout(1920, 1032, 96, 60), (LABEL_W, 19));
            assert_eq!(layout(3840, 2112, 96, 60), (LABEL_W, 45));
            assert_eq!(layout(3840, 2064, 192, 60), (LABEL_W, 19)); // 4K at 200% is as roomy as 1080p
        }

        // one test: only one window can be open at a time
        #[test]
        fn names_window() {
            saves_and_cancels();
            sixty_accounts_scroll();
        }

        fn sixty_accounts_scroll() {
            const N: i32 = 60;
            let t = std::thread::spawn(|| {
                let texts = Texts { title: "t".into(), hint: "h".into(), save: "s".into(), cancel: "c".into(), rtl: false };
                let rows: Vec<Row> =
                    (0..N).map(|i| Row { account: i.to_string(), label: i.to_string(), name: format!("n{i}"), current: i == 0 }).collect();
                ask(&texts, &rows)
            });
            let hwnd = wait_for_window();
            unsafe {
                let list = GetDlgItem(hwnd, LIST);
                let (first, last) = (GetDlgItem(list, FIRST_EDIT), GetDlgItem(list, FIRST_EDIT + N - 1));
                let shown = |e: HWND| rect(e).top >= rect(list).top && rect(e).bottom <= rect(list).bottom;
                // the buttons stay below the list, and the window uses the screen's height but not all of it
                assert!(rect(GetDlgItem(hwnd, IDOK)).top >= rect(list).bottom);
                assert!(rect(GetDlgItem(hwnd, IDOK)).bottom <= rect(hwnd).bottom);
                let (work, window) = (work_area(), rect(hwnd));
                let percent = (window.bottom - window.top) * 100 / (work.bottom - work.top);
                assert!((60..=85).contains(&percent), "window height: {percent}% of the screen");
                assert!(shown(first) && !shown(last));
                // Tab to the last text box: it scrolls into view
                let focus = |e: HWND, i: i32| {
                    SendMessageW(list, WM_COMMAND, (EN_SETFOCUS as usize) << 16 | (FIRST_EDIT + i) as usize, e as isize);
                };
                focus(last, N - 1);
                assert!(shown(last) && !shown(first));
                focus(first, 0);
                assert!(shown(first) && !shown(last));
                // the scroll bar and the wheel
                SendMessageW(list, WM_VSCROLL, SB_BOTTOM as usize, 0);
                assert!(shown(last));
                SendMessageW(hwnd, WM_MOUSEWHEEL, (120 * 100) << 16, 0);
                assert!(shown(first));
                SendMessageW(last, WM_SETTEXT, 0, wide("new").as_ptr() as isize);
                PostMessageW(hwnd, WM_COMMAND, IDOK as usize, 0);
            }
            let got = t.join().unwrap().unwrap();
            assert_eq!(got.len(), N as usize);
            assert_eq!(got[0].1, "n0");
            assert_eq!(got[N as usize - 1], ((N - 1).to_string(), "new".to_string()));
        }

        fn saves_and_cancels() {
            let row = |a: &str, name: &str| Row { account: a.into(), label: a.into(), name: name.into(), current: a == "a" };
            for (button, want) in [(IDOK, Some("새 이름")), (IDCANCEL, None)] {
                let t = std::thread::spawn(move || {
                    let texts = Texts { title: "t".into(), hint: "h".into(), save: "s".into(), cancel: "c".into(), rtl: false };
                    ask(&texts, &[row("a", "old"), row("b", "kept")])
                });
                let hwnd = wait_for_window();
                unsafe {
                    SendMessageW(GetDlgItem(GetDlgItem(hwnd, LIST), FIRST_EDIT), WM_SETTEXT, 0, wide(" 새 이름 ").as_ptr() as isize);
                    PostMessageW(hwnd, WM_COMMAND, button as usize, 0);
                }
                let got = t.join().unwrap();
                assert_eq!(got, want.map(|n| vec![("a".to_string(), n.to_string()), ("b".to_string(), "kept".to_string())]));
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub fn open(texts: Texts, mut rows: Vec<Row>, save: impl Fn(Names) + Send + 'static) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static OPEN: AtomicBool = AtomicBool::new(false);
    // texts are passed as arguments, never put into the script
    const PICK: &str = "on run argv\nactivate\n\
        set r to choose from list (items 3 thru -1 of argv) with title (item 1 of argv) with prompt (item 2 of argv)\n\
        if r is false then return \"\"\nreturn item 1 of r\nend run";
    const TYPE: &str = "on run argv\nactivate\n\
        set r to display dialog (item 2 of argv) default answer (item 3 of argv) with title (item 1 of argv) \
        buttons {item 5 of argv, item 4 of argv} default button 2 cancel button 1\nreturn text returned of r\nend run";
    fn script(code: &str, args: &[&str]) -> Option<String> {
        let out = std::process::Command::new("/usr/bin/osascript").arg("-e").arg(code).args(args).output().ok()?;
        // cancelling a dialog ends the script with an error
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
    if rows.is_empty() || OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        loop {
            let lines: Vec<String> = rows
                .iter()
                .enumerate()
                .map(|(i, r)| format!("{}. {}{}{}", i + 1, r.label, if r.name.is_empty() { "" } else { "  ·  " }, r.name))
                .collect();
            let mut args = vec![texts.title.as_str(), texts.hint.as_str()];
            args.extend(lines.iter().map(String::as_str));
            let Some(line) = script(PICK, &args) else { break };
            let Some(i) = line.split('.').next().and_then(|n| n.parse::<usize>().ok()) else { break };
            let Some(row) = rows.get_mut(i.wrapping_sub(1)) else { break };
            if let Some(name) = script(TYPE, &[&texts.title, &row.label, &row.name, &texts.save, &texts.cancel]) {
                row.name = name;
                save(vec![(row.account.clone(), row.name.clone())]);
            }
        }
        OPEN.store(false, Ordering::SeqCst);
    });
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn open(texts: Texts, rows: Vec<Row>, save: impl Fn(Names) + Send + 'static) {
    use gtk::prelude::*;
    use std::cell::RefCell;
    thread_local!(static OPEN: RefCell<Option<gtk::Dialog>> = const { RefCell::new(None) });
    if let Some(d) = OPEN.with(|o| o.borrow().clone()) {
        d.present();
        return;
    }
    let d = gtk::Dialog::new();
    d.set_title(&texts.title);
    d.add_button(&texts.cancel, gtk::ResponseType::Cancel);
    d.add_button(&texts.save, gtk::ResponseType::Accept);
    d.set_default_response(gtk::ResponseType::Accept);
    let grid = gtk::Grid::new();
    grid.set_row_spacing(8);
    grid.set_column_spacing(12);
    grid.set_border_width(12);
    let hint = gtk::Label::new(Some(&texts.hint));
    hint.set_line_wrap(true);
    hint.set_xalign(0.0);
    hint.set_margin_start(12);
    hint.set_margin_end(12);
    hint.set_margin_top(12);
    // the list grows with the screen (80% of its height, less the rest of the window), then scrolls
    let screen_h = gtk::gdk::Display::default()
        .and_then(|s| s.primary_monitor().or_else(|| s.monitor(0)))
        .map_or(720, |m| m.workarea().height());
    let max_h = (screen_h * 80 / 100 - 160).max(120);
    let many = rows.len() as i32 * 42 > max_h;
    let mut entries = Vec::new();
    for (i, r) in rows.into_iter().enumerate() {
        let label = gtk::Label::new(Some(&r.label));
        label.set_xalign(0.0);
        if r.current {
            label.set_markup(&format!("<b>{}</b>", gtk::glib::markup_escape_text(&r.label)));
        }
        let entry = gtk::Entry::new();
        entry.set_text(&r.name);
        entry.set_max_length(60);
        entry.set_activates_default(true);
        grid.attach(&label, 0, i as i32 + 1, 1, 1);
        grid.attach(&entry, 1, i as i32 + 1, 1, 1);
        entries.push((r.account, entry));
    }
    d.content_area().add(&hint);
    if many {
        // the box that gets the focus scrolls into view
        let scrolled = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_min_content_height(max_h);
        scrolled.add(&grid);
        grid.set_focus_vadjustment(&scrolled.vadjustment());
        d.content_area().add(&scrolled);
    } else {
        d.content_area().add(&grid);
    }
    d.connect_response(move |d, response| {
        if response == gtk::ResponseType::Accept {
            save(entries.iter().map(|(a, e)| (a.clone(), e.text().trim().to_string())).collect());
        }
        OPEN.with(|o| o.borrow_mut().take());
        #[allow(unused_unsafe)]
        unsafe {
            d.destroy()
        };
    });
    d.show_all();
    d.present();
    OPEN.with(|o| *o.borrow_mut() = Some(d));
}
