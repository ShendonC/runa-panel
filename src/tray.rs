//! Native Win32 system tray icon with clean submenus (never overflows with many scenes!),
//! left-click Studio launcher, and Windows monitor-off power notification (GUID_CONSOLE_DISPLAY_STATE).

use crate::scene::list_scenes;
use crate::studio::SharedStudioState;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Power::{
    RegisterPowerSettingNotification, UnregisterPowerSettingNotification, POWERBROADCAST_SETTING,
};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetMessageW, GetSystemMetrics, LoadImageW, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenu,
    TranslateMessage, DEVICE_NOTIFY_WINDOW_HANDLE, HICON, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR,
    MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, MSGFLT_ALLOW, SM_CXSMICON, SM_CYSMICON,
    SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP, WM_COMMAND, WM_DESTROY, WM_LBUTTONUP,
    WM_NULL, WM_POWERBROADCAST, WM_RBUTTONUP, WNDCLASSW,
};

const TRAY_PNG_32: &[u8] = include_bytes!("../assets/icons/runa-panel_tray_32.png");
const TRAY_PNG_16: &[u8] = include_bytes!("../assets/icons/runa-panel_tray_16.png");

static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

const WM_TRAY: u32 = WM_APP + 1;
const ID_OPEN_STUDIO: usize = 500;
const ID_SCENE_BASE: usize = 1000;
const ID_SCENE_MAX: usize = 1020;
const ID_BRI_25: usize = 2001;
const ID_BRI_50: usize = 2002;
const ID_BRI_75: usize = 2003;
const ID_BRI_85: usize = 2004;
const ID_BRI_100: usize = 2005;
const ID_PAUSE: usize = 3001;
const ID_EXIT: usize = 9001;
const MAX_TRAY_SCENES: usize = 6;

const PBT_APMSUSPEND: usize = 0x0004;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
const PBT_POWERSETTINGCHANGE: usize = 0x8013;

// GUID_CONSOLE_DISPLAY_STATE {6FE69556-704A-47A0-8F24-C28D936FDA47}
const GUID_CONSOLE_DISPLAY_STATE: GUID = GUID {
    data1: 0x6fe69556,
    data2: 0x704a,
    data3: 0x47a0,
    data4: [0x8f, 0x24, 0xc2, 0x8d, 0x93, 0x6f, 0xda, 0x47],
};

#[derive(Debug, Clone)]
pub enum TrayCommand {
    SelectScene(String),
    ReloadScene,
    ApplySettings,
    SetBrightness(u8),
    TogglePause,
    DisplayOff,
    DisplayOn,
    Suspend,
    Resume,
    Quit,
}

struct TrayState {
    root: PathBuf,
    tx: Sender<TrayCommand>,
    shared: Arc<SharedStudioState>,
    icon: HICON,
    scene_ids: Vec<String>,
}

static mut TRAY_STATE_PTR: *mut TrayState = ptr::null_mut();

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn open_studio_browser(port: u16) {
    let url = wide(&format!("http://127.0.0.1:{}", port));
    let verb = wide("open");
    unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            url.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Load the bespoke multi-size Runa Panel icon at the exact native Windows DPI
/// (16px @ 100%, 20px @ 125%, 24px @ 150%, 32px @ 200%) from the embedded EXE resource #1,
/// falling back cleanly to the embedded optically pixel-snapped tray PNGs.
fn load_brand_tray_icon(hinst: HINSTANCE) -> HICON {
    unsafe {
        let cx = GetSystemMetrics(SM_CXSMICON).max(16);
        let cy = GetSystemMetrics(SM_CYSMICON).max(16);

        let res_icon = LoadImageW(
            hinst,
            1usize as *const u16,
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR,
        ) as HICON;
        if !res_icon.is_null() {
            return res_icon;
        }

        let png_bytes = if cx <= 16 { TRAY_PNG_16 } else { TRAY_PNG_32 };
        if let Some(icon) = hicon_from_png_bytes(png_bytes) {
            return icon;
        }
        ptr::null_mut()
    }
}

unsafe fn hicon_from_png_bytes(bytes: &[u8]) -> Option<HICON> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut bgra = vec![0u8; w * h * 4];
    let stride = w.div_ceil(8).div_ceil(2) * 2;
    let mut mask = vec![0u8; h * stride];

    for y in 0..h {
        for x in 0..w {
            let p = img.get_pixel(x as u32, y as u32).0;
            let idx = (y * w + x) * 4;
            bgra[idx] = p[2];
            bgra[idx + 1] = p[1];
            bgra[idx + 2] = p[0];
            bgra[idx + 3] = p[3];
            if p[3] < 16 {
                mask[y * stride + (x / 8)] |= 1 << (7 - (x % 8));
            }
        }
    }

    let h_color = CreateBitmap(w as i32, h as i32, 1, 32, bgra.as_ptr() as *const _);
    let h_mask = CreateBitmap(w as i32, h as i32, 1, 1, mask.as_ptr() as *const _);
    if h_color.is_null() || h_mask.is_null() {
        if !h_color.is_null() {
            DeleteObject(h_color as _);
        }
        if !h_mask.is_null() {
            DeleteObject(h_mask as _);
        }
        return None;
    }
    let ii = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: h_mask,
        hbmColor: h_color,
    };
    let icon = CreateIconIndirect(&ii);
    DeleteObject(h_color as _);
    DeleteObject(h_mask as _);
    if icon.is_null() { None } else { Some(icon) }
}

unsafe fn register_panel_tray_icon(hwnd: HWND, icon: HICON) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = icon;
    let tip = wide("RunaPanel · Clique p/ abrir Studio");
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let res = std::panic::catch_unwind(|| {
        let tb_msg = WM_TASKBAR_CREATED.load(Ordering::Relaxed);
        if tb_msg != 0 && msg == tb_msg {
            if !TRAY_STATE_PTR.is_null() {
                let st = &*TRAY_STATE_PTR;
                register_panel_tray_icon(hwnd, st.icon);
            }
            return 0;
        }
        match msg {
        WM_TRAY => {
            let ev = (lparam as u32) & 0xFFFF;
            if ev == WM_LBUTTONUP {
                // Left-click directly opens RunaPanel Studio
                if !TRAY_STATE_PTR.is_null() {
                    let st = &*TRAY_STATE_PTR;
                    let port = st.shared.cfg.lock().map(|c| c.studio_port).unwrap_or(8794);
                    open_studio_browser(port);
                }
            } else if ev == WM_RBUTTONUP {
                show_context_menu(hwnd);
            }
            0
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            if !TRAY_STATE_PTR.is_null() {
                let st = &*TRAY_STATE_PTR;
                if id == ID_OPEN_STUDIO {
                    let port = st.shared.cfg.lock().map(|c| c.studio_port).unwrap_or(8794);
                    open_studio_browser(port);
                } else if (ID_SCENE_BASE..=ID_SCENE_MAX).contains(&id) {
                    let idx = id - ID_SCENE_BASE;
                    if let Some(scene_id) = st.scene_ids.get(idx) {
                        let _ = st.tx.send(TrayCommand::SelectScene(scene_id.clone()));
                    }
                } else {
                    match id {
                        ID_BRI_25 => {
                            let _ = st.tx.send(TrayCommand::SetBrightness(25));
                        }
                        ID_BRI_50 => {
                            let _ = st.tx.send(TrayCommand::SetBrightness(50));
                        }
                        ID_BRI_75 => {
                            let _ = st.tx.send(TrayCommand::SetBrightness(75));
                        }
                        ID_BRI_85 => {
                            let _ = st.tx.send(TrayCommand::SetBrightness(85));
                        }
                        ID_BRI_100 => {
                            let _ = st.tx.send(TrayCommand::SetBrightness(100));
                        }
                        ID_PAUSE => {
                            let _ = st.tx.send(TrayCommand::TogglePause);
                        }
                        ID_EXIT => {
                            let _ = st.tx.send(TrayCommand::Quit);
                            DestroyWindow(hwnd);
                        }
                        _ => {}
                    }
                }
            }
            0
        }
        WM_POWERBROADCAST => {
            if !TRAY_STATE_PTR.is_null() {
                let st = &*TRAY_STATE_PTR;
                if wparam == PBT_APMSUSPEND {
                    let _ = st.tx.send(TrayCommand::Suspend);
                } else if wparam == PBT_APMRESUMEAUTOMATIC {
                    let _ = st.tx.send(TrayCommand::Resume);
                } else if wparam == PBT_POWERSETTINGCHANGE && lparam != 0 {
                    let pbs = &*(lparam as *const POWERBROADCAST_SETTING);
                    if pbs.PowerSetting.data1 == GUID_CONSOLE_DISPLAY_STATE.data1
                        && pbs.DataLength >= 4
                    {
                        let state = *(pbs.Data.as_ptr() as *const u32);
                        if state == 0 {
                            let _ = st.tx.send(TrayCommand::DisplayOff);
                        } else {
                            let _ = st.tx.send(TrayCommand::DisplayOn);
                        }
                    }
                }
            }
            1
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    });
    res.unwrap_or(0)
}

unsafe fn show_context_menu(hwnd: HWND) {
    if TRAY_STATE_PTR.is_null() {
        return;
    }
    let st = &mut *TRAY_STATE_PTR;
    let cfg = st.shared.cfg.lock().map(|c| c.clone()).unwrap_or_default();
    let scenes = list_scenes(&st.root);
    st.scene_ids = scenes.iter().take(MAX_TRAY_SCENES).map(|s| s.id.clone()).collect();

    let hmenu = CreatePopupMenu();
    let hsub_scenes = CreatePopupMenu();
    let hsub_bri = CreatePopupMenu();
    if hmenu.is_null() || hsub_scenes.is_null() || hsub_bri.is_null() {
        if !hmenu.is_null() {
            DestroyMenu(hmenu);
        }
        if !hsub_scenes.is_null() {
            DestroyMenu(hsub_scenes);
        }
        if !hsub_bri.is_null() {
            DestroyMenu(hsub_bri);
        }
        return;
    }

    let add_item = |menu: _, id: usize, label: &str, checked: bool| {
        let w = wide(label);
        let flags = MF_STRING | if checked { MF_CHECKED } else { 0 };
        AppendMenuW(menu, flags, id, w.as_ptr());
    };

    // Submenu 1: Quick scene switcher (capped cleanly at MAX_TRAY_SCENES; full library lives in Studio)
    for (i, sc) in scenes.iter().take(MAX_TRAY_SCENES).enumerate() {
        add_item(hsub_scenes, ID_SCENE_BASE + i, &sc.name, sc.id == cfg.active_scene);
    }
    if scenes.len() > MAX_TRAY_SCENES {
        AppendMenuW(hsub_scenes, MF_SEPARATOR, 0, ptr::null());
        add_item(
            hsub_scenes,
            ID_OPEN_STUDIO,
            &format!("Ver todas as {} cenas no Studio...", scenes.len()),
            false,
        );
    }

    // Submenu 2: Brightness presets
    add_item(hsub_bri, ID_BRI_25, "25% (Noturno)", cfg.brightness <= 35);
    add_item(hsub_bri, ID_BRI_50, "50%", cfg.brightness > 35 && cfg.brightness <= 62);
    add_item(hsub_bri, ID_BRI_75, "75%", cfg.brightness > 62 && cfg.brightness <= 80);
    add_item(hsub_bri, ID_BRI_85, "85% (Padrao)", cfg.brightness > 80 && cfg.brightness <= 92);
    add_item(hsub_bri, ID_BRI_100, "100% (Maximo)", cfg.brightness > 92);

    // Compact 5-item root menu (never overflows regardless of scene count)
    add_item(hmenu, ID_OPEN_STUDIO, "Abrir RunaPanel Studio...", false);
    SetMenuDefaultItem(hmenu, ID_OPEN_STUDIO as u32, 0);
    AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());

    let lbl_scenes = wide("Trocar Cena");
    AppendMenuW(hmenu, MF_POPUP, hsub_scenes as usize, lbl_scenes.as_ptr());

    let lbl_bri = wide(&format!("Brilho ({}%)", cfg.brightness));
    AppendMenuW(hmenu, MF_POPUP, hsub_bri as usize, lbl_bri.as_ptr());

    add_item(
        hmenu,
        ID_PAUSE,
        if cfg.paused {
            "Retomar Tela"
        } else {
            "Pausar / Escurecer Tela"
        },
        cfg.paused,
    );
    AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
    add_item(hmenu, ID_EXIT, "Sair do RunaPanel", false);

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(hmenu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, ptr::null());
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(hmenu); // Automatically destroys attached submenus
}

pub fn run_tray_loop(
    root: PathBuf,
    tx: Sender<TrayCommand>,
    shared: Arc<SharedStudioState>,
) {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(ptr::null());
        let cls_name = wide("RunaPanelTrayClass");

        let icon = load_brand_tray_icon(hinst);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon,
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: cls_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let title = wide("RunaPanel");
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null(),
        );
        if hwnd.is_null() {
            if !icon.is_null() {
                DestroyIcon(icon);
            }
            let _ = tx.send(TrayCommand::Quit);
            return;
        }

        let tb_name = wide("TaskbarCreated");
        let tb_msg = RegisterWindowMessageW(tb_name.as_ptr());
        WM_TASKBAR_CREATED.store(tb_msg, Ordering::Release);
        if tb_msg != 0 {
            // Allow Medium-IL Explorer.EXE to broadcast TaskbarCreated to our elevated tray window.
            ChangeWindowMessageFilterEx(hwnd, tb_msg, MSGFLT_ALLOW, ptr::null_mut());
        }

        let power_reg = RegisterPowerSettingNotification(
            hwnd as _,
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        );

        let boxed = Box::new(TrayState {
            root,
            tx,
            shared,
            icon,
            scene_ids: Vec::new(),
        });
        TRAY_STATE_PTR = Box::into_raw(boxed);

        register_panel_tray_icon(hwnd, icon);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if power_reg != 0 {
            UnregisterPowerSettingNotification(power_reg);
        }
        let mut del_nid: NOTIFYICONDATAW = std::mem::zeroed();
        del_nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        del_nid.hWnd = hwnd;
        del_nid.uID = 1;
        Shell_NotifyIconW(NIM_DELETE, &del_nid);
        if !TRAY_STATE_PTR.is_null() {
            let st = Box::from_raw(TRAY_STATE_PTR);
            TRAY_STATE_PTR = ptr::null_mut();
            if !st.icon.is_null() {
                DestroyIcon(st.icon);
            }
        }
    }
}
