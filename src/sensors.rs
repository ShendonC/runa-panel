//! Native zero-bloat hardware telemetry collector (AMD PawnIO + NVIDIA NVML + Win32).
//! - NVIDIA GPU: C:\Windows\System32\nvml.dll (model, temp, load, VRAM, power W, fan %, core clock)
//! - AMD Ryzen CPU Temp & Watts: PawnIOLib.dll + signed AMDFamily17.bin (protected by Global\Access_PCI mutex)
//! - CPU Model / Base Clock / Load / Boost Clock: Win32 Registry + GetSystemTimes + PDH "% Processor Performance"
//! - RAM / Disk C: / Network throughput: Win32 GlobalMemoryStatusEx, GetDiskFreeSpaceExW, GetIfTable2

use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CString};
use std::path::Path;
use std::ptr;
use std::time::Instant;
use windows_sys::Win32::Foundation::{
    CloseHandle, FreeLibrary, FILETIME, HANDLE, HMODULE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD,
    REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetSystemTimes, ReleaseMutex, WaitForSingleObject,
};

const HISTORY_LEN: usize = 60;
const FALLBACK_BASE_CLOCK_GHZ: f32 = 4.20;

#[derive(Debug, Clone)]
pub struct TelemetrySnapshot {
    pub cpu_name: String,
    pub cpu_temp_c: Option<f32>,
    pub cpu_load_pct: f32,
    pub cpu_clock_ghz: f32,
    pub cpu_power_w: Option<f32>,
    pub cpu_temp_history: Vec<f32>,
    pub cpu_peak_temp: Option<f32>,

    pub gpu_name: String,
    pub gpu_temp_c: Option<f32>,
    pub gpu_load_pct: f32,
    pub gpu_vram_used_gb: f32,
    pub gpu_vram_total_gb: f32,
    pub gpu_power_w: f32,
    pub gpu_fan_pct: u32,
    pub gpu_clock_mhz: u32,
    pub gpu_temp_history: Vec<f32>,

    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub ram_pct: f32,

    pub disk_c_pct: f32,
    pub disk_c_free_gb: f32,

    pub net_rx_mb_s: f32,
    pub net_tx_mb_s: f32,
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            cpu_name: "CPU".into(),
            cpu_temp_c: Some(46.0),
            cpu_load_pct: 8.0,
            cpu_clock_ghz: 5.18,
            cpu_power_w: Some(44.0),
            cpu_temp_history: vec![45.0, 46.0, 46.5, 47.0, 46.0],
            cpu_peak_temp: Some(47.0),
            gpu_name: "GPU".into(),
            gpu_temp_c: Some(44.0),
            gpu_load_pct: 10.0,
            gpu_vram_used_gb: 3.2,
            gpu_vram_total_gb: 16.0,
            gpu_power_w: 48.0,
            gpu_fan_pct: 0,
            gpu_clock_mhz: 2610,
            gpu_temp_history: vec![43.0, 44.0, 44.0, 45.0, 44.0],
            ram_used_gb: 13.4,
            ram_total_gb: 32.0,
            ram_pct: 42.0,
            disk_c_pct: 64.0,
            disk_c_free_gb: 180.0,
            net_rx_mb_s: 0.4,
            net_tx_mb_s: 0.1,
        }
    }
}

/// Shorten verbose Windows CPU registry brand strings into crisp LCD badges
/// (e.g. "AMD Ryzen 7 9800X3D 8-Core Processor" -> "9800X3D", "Intel(R) Core(TM) i9-14900K" -> "i9-14900K").
pub fn format_cpu_badge(raw: &str) -> String {
    let cleaned = raw
        .replace("(R)", "")
        .replace("(TM)", "")
        .replace("Processor", "")
        .replace("CPU", "");
    let tokens: Vec<&str> = cleaned.split_whitespace().collect();
    // Prefer the specific SKU token (contains digits, e.g., 9800X3D, 7800X3D, i9-14900K, Ultra 9 285K)
    for tok in &tokens {
        let lower = tok.to_ascii_lowercase();
        if lower.contains("core") || lower.contains("ghz") || lower.ends_with("-core") {
            continue;
        }
        if tok.chars().any(|c| c.is_ascii_digit()) && tok.len() >= 4 {
            return tok.to_string();
        }
    }
    let fallback: String = tokens.into_iter().take(3).collect::<Vec<_>>().join(" ");
    if fallback.is_empty() {
        "CPU".to_string()
    } else {
        fallback.chars().take(14).collect()
    }
}

/// Shorten NVML GPU model names into crisp LCD badges
/// (e.g. "NVIDIA GeForce RTX 5080" -> "RTX 5080", "NVIDIA RTX 4090" -> "RTX 4090").
pub fn format_gpu_badge(raw: &str) -> String {
    let cleaned = raw
        .replace("NVIDIA", "")
        .replace("GeForce", "")
        .replace("Laptop GPU", "Mobile")
        .trim()
        .to_string();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        "GPU".to_string()
    } else {
        collapsed.chars().take(16).collect()
    }
}

fn detect_cpu_identity() -> (String, f32) {
    let subkey: Vec<u16> = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut name = "CPU".to_string();
    let mut base_ghz = FALLBACK_BASE_CLOCK_GHZ;
    unsafe {
        let mut hkey: HKEY = ptr::null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey) == 0 {
            let val_name: Vec<u16> = "ProcessorNameString".encode_utf16().chain(Some(0)).collect();
            let mut ty: u32 = 0;
            let mut buf = [0u16; 128];
            let mut cb = (buf.len() * 2) as u32;
            if RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                ptr::null(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
            ) == 0
                && ty == REG_SZ
                && cb >= 2
            {
                let u16_len = (cb as usize / 2).min(buf.len());
                let end = buf[..u16_len].iter().position(|&c| c == 0).unwrap_or(u16_len);
                let raw = String::from_utf16_lossy(&buf[..end]);
                name = format_cpu_badge(&raw);
            }

            let mhz_name: Vec<u16> = "~MHz".encode_utf16().chain(Some(0)).collect();
            let mut mhz: u32 = 0;
            let mut cb_mhz: u32 = 4;
            if RegQueryValueExW(
                hkey,
                mhz_name.as_ptr(),
                ptr::null(),
                &mut ty,
                &mut mhz as *mut u32 as *mut u8,
                &mut cb_mhz,
            ) == 0
                && ty == REG_DWORD
                && (800..=7000).contains(&mhz)
            {
                base_ghz = mhz as f32 / 1000.0;
            }
            RegCloseKey(hkey);
        }
    }
    (name, base_ghz)
}

fn load_dll(path: &str) -> HMODULE {
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    unsafe { LoadLibraryW(wide.as_ptr()) }
}

// ---- NVML FFI ----
#[repr(C)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}
#[repr(C)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

type FnNvmlInit = unsafe extern "C" fn() -> i32;
type FnNvmlShutdown = unsafe extern "C" fn() -> i32;
type FnNvmlGetHandle = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type FnNvmlGetTemp = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type FnNvmlGetUtil = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32;
type FnNvmlGetMem = unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32;
type FnNvmlGetPower = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type FnNvmlGetFan = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type FnNvmlGetClock = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type FnNvmlGetName = unsafe extern "C" fn(*mut c_void, *mut c_char, u32) -> i32;

struct NvmlReader {
    module: HMODULE,
    device: *mut c_void,
    gpu_badge: String,
    fn_shutdown: FnNvmlShutdown,
    fn_temp: FnNvmlGetTemp,
    fn_util: FnNvmlGetUtil,
    fn_mem: FnNvmlGetMem,
    fn_power: FnNvmlGetPower,
    fn_fan: FnNvmlGetFan,
    fn_clock: FnNvmlGetClock,
}

unsafe impl Send for NvmlReader {}

impl NvmlReader {
    fn open() -> Option<Self> {
        let module = load_dll(r"C:\Windows\System32\nvml.dll");
        if module.is_null() {
            return None;
        }
        unsafe {
            let get = |name: &str| -> Option<*const c_void> {
                let c = CString::new(name).ok()?;
                GetProcAddress(module, c.as_ptr() as *const u8).map(|f| f as *const c_void)
            };
            let fn_init: FnNvmlInit = std::mem::transmute(get("nvmlInit_v2")?);
            let fn_shutdown: FnNvmlShutdown = std::mem::transmute(get("nvmlShutdown")?);
            let fn_handle: FnNvmlGetHandle = std::mem::transmute(get("nvmlDeviceGetHandleByIndex_v2")?);
            let fn_temp: FnNvmlGetTemp = std::mem::transmute(get("nvmlDeviceGetTemperature")?);
            let fn_util: FnNvmlGetUtil = std::mem::transmute(get("nvmlDeviceGetUtilizationRates")?);
            let fn_mem: FnNvmlGetMem = std::mem::transmute(get("nvmlDeviceGetMemoryInfo")?);
            let fn_power: FnNvmlGetPower = std::mem::transmute(get("nvmlDeviceGetPowerUsage")?);
            let fn_fan: FnNvmlGetFan = std::mem::transmute(get("nvmlDeviceGetFanSpeed")?);
            let fn_clock: FnNvmlGetClock = std::mem::transmute(get("nvmlDeviceGetClockInfo")?);
            let fn_name: Option<FnNvmlGetName> =
                get("nvmlDeviceGetName").map(|p| std::mem::transmute(p));

            if fn_init() != 0 {
                FreeLibrary(module);
                return None;
            }
            let mut dev = ptr::null_mut();
            if fn_handle(0, &mut dev) != 0 || dev.is_null() {
                fn_shutdown();
                FreeLibrary(module);
                return None;
            }
            let mut gpu_badge = "GPU".to_string();
            if let Some(f_name) = fn_name {
                let mut name_buf = [0u8; 96];
                if f_name(dev, name_buf.as_mut_ptr() as *mut c_char, name_buf.len() as u32) == 0 {
                    let end = name_buf.iter().position(|&b| b == 0).unwrap_or(name_buf.len());
                    let raw = String::from_utf8_lossy(&name_buf[..end]);
                    gpu_badge = format_gpu_badge(&raw);
                }
            }
            Some(Self {
                module,
                device: dev,
                gpu_badge,
                fn_shutdown,
                fn_temp,
                fn_util,
                fn_mem,
                fn_power,
                fn_fan,
                fn_clock,
            })
        }
    }

    fn sample(&self, snap: &mut TelemetrySnapshot) {
        snap.gpu_name = self.gpu_badge.clone();
        unsafe {
            let mut temp = 0u32;
            if (self.fn_temp)(self.device, 0, &mut temp) == 0 {
                snap.gpu_temp_c = Some(temp as f32);
            }
            let mut util = NvmlUtilization { gpu: 0, memory: 0 };
            if (self.fn_util)(self.device, &mut util) == 0 {
                snap.gpu_load_pct = util.gpu as f32;
            }
            let mut mem = NvmlMemory { total: 0, free: 0, used: 0 };
            if (self.fn_mem)(self.device, &mut mem) == 0 {
                snap.gpu_vram_used_gb = mem.used as f32 / (1024.0 * 1024.0 * 1024.0);
                snap.gpu_vram_total_gb = (mem.total as f32 / (1024.0 * 1024.0 * 1024.0)).round();
            }
            let mut mw = 0u32;
            if (self.fn_power)(self.device, &mut mw) == 0 {
                snap.gpu_power_w = mw as f32 / 1000.0;
            }
            let mut fan = 0u32;
            if (self.fn_fan)(self.device, &mut fan) == 0 {
                snap.gpu_fan_pct = fan;
            }
            let mut clk = 0u32;
            if (self.fn_clock)(self.device, 0, &mut clk) == 0 {
                snap.gpu_clock_mhz = clk;
            }
        }
    }
}

impl Drop for NvmlReader {
    fn drop(&mut self) {
        unsafe {
            (self.fn_shutdown)();
            FreeLibrary(self.module);
        }
    }
}

// ---- PawnIO FFI (signed AMDFamily17.bin for Ryzen 7 9800X3D) ----
type FnPawnOpen = unsafe extern "system" fn(*mut HANDLE) -> i32;
type FnPawnLoad = unsafe extern "system" fn(HANDLE, *const u8, usize) -> i32;
type FnPawnExec = unsafe extern "system" fn(
    HANDLE,
    *const c_char,
    *const u64,
    usize,
    *mut u64,
    usize,
    *mut usize,
) -> i32;
type FnPawnClose = unsafe extern "system" fn(HANDLE) -> i32;

const F17H_M01H_THM_TCON_CUR_TMP: u64 = 0x0005_9800;
const F17H_TEMP_RANGE_SEL_MASK: u32 = 1 << 19;
const F17H_TEMP_TJ_SEL_MASK: u32 = 3 << 16;
const MSR_PWR_UNIT: u64 = 0xC001_0299;
const MSR_PKG_ENERGY_STAT: u64 = 0xC001_029B;

struct PawnIoAmd {
    module: HMODULE,
    handle: HANDLE,
    pci_mutex: HANDLE,
    fn_exec: FnPawnExec,
    fn_close: FnPawnClose,
    energy_unit: f64,
    last_energy: Option<(u32, Instant)>,
}

unsafe impl Send for PawnIoAmd {}

impl PawnIoAmd {
    fn open(root: &Path) -> Option<Self> {
        let blob_path = root.join("assets").join("AMDFamily17.bin");
        let blob = std::fs::read(&blob_path).ok()?;
        let module = load_dll(r"C:\Program Files\PawnIO\PawnIOLib.dll");
        if module.is_null() {
            return None;
        }
        unsafe {
            let get = |name: &str| -> Option<*const c_void> {
                let c = CString::new(name).ok()?;
                GetProcAddress(module, c.as_ptr() as *const u8).map(|f| f as *const c_void)
            };
            let fn_open: FnPawnOpen = std::mem::transmute(get("pawnio_open")?);
            let fn_load: FnPawnLoad = std::mem::transmute(get("pawnio_load")?);
            let fn_exec: FnPawnExec = std::mem::transmute(get("pawnio_execute")?);
            let fn_close: FnPawnClose = std::mem::transmute(get("pawnio_close")?);

            let mut handle: HANDLE = ptr::null_mut();
            if fn_open(&mut handle) != 0 || handle.is_null() {
                FreeLibrary(module);
                return None;
            }
            if fn_load(handle, blob.as_ptr(), blob.len()) != 0 {
                fn_close(handle);
                FreeLibrary(module);
                return None;
            }

            // Global PCI config-space mutex shared with FanControl / LibreHardwareMonitor / HWiNFO
            let mtx_name: Vec<u16> = r"Global\Access_PCI".encode_utf16().chain(Some(0)).collect();
            let pci_mutex = CreateMutexW(ptr::null(), 0, mtx_name.as_ptr());

            let mut inst = Self {
                module,
                handle,
                pci_mutex,
                fn_exec,
                fn_close,
                energy_unit: 0.5_f64.powi(16),
                last_energy: None,
            };

            if let Some(raw_unit) = inst.read_msr(MSR_PWR_UNIT) {
                let esu = ((raw_unit >> 8) & 0x1F) as i32;
                if esu > 0 && esu < 31 {
                    inst.energy_unit = 0.5_f64.powi(esu);
                }
            }
            Some(inst)
        }
    }

    fn read_smn(&self, addr: u64) -> Option<u32> {
        unsafe {
            // Strictly require Global\Access_PCI mutex before touching SMN registers so we
            // NEVER collide with FanControl.Service / LibreHardwareMonitor / HWiNFO.
            if self.pci_mutex.is_null() {
                return None;
            }
            let wait = WaitForSingleObject(self.pci_mutex, 40);
            if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
                return None;
            }
            let name = b"ioctl_read_smn\0";
            let input = [addr];
            let mut output = [0u64; 1];
            let mut ret = 0usize;
            let hr = (self.fn_exec)(
                self.handle,
                name.as_ptr() as *const c_char,
                input.as_ptr(),
                1,
                output.as_mut_ptr(),
                1,
                &mut ret,
            );
            ReleaseMutex(self.pci_mutex);
            if hr == 0 && ret >= 1 {
                Some(output[0] as u32)
            } else {
                None
            }
        }
    }

    fn read_msr(&self, index: u64) -> Option<u64> {
        unsafe {
            let name = b"ioctl_read_msr\0";
            let input = [index];
            let mut output = [0u64; 1];
            let mut ret = 0usize;
            let hr = (self.fn_exec)(
                self.handle,
                name.as_ptr() as *const c_char,
                input.as_ptr(),
                1,
                output.as_mut_ptr(),
                1,
                &mut ret,
            );
            if hr == 0 && ret >= 1 {
                Some(output[0])
            } else {
                None
            }
        }
    }

    fn sample(&mut self, snap: &mut TelemetrySnapshot) {
        if let Some(raw) = self.read_smn(F17H_M01H_THM_TCON_CUR_TMP) {
            let offset_flag = (raw & F17H_TEMP_RANGE_SEL_MASK) != 0
                || (raw & F17H_TEMP_TJ_SEL_MASK) == F17H_TEMP_TJ_SEL_MASK;
            let mut temp = ((raw >> 21) as f32) * 0.125;
            if offset_flag {
                temp -= 49.0;
            }
            if (5.0..=115.0).contains(&temp) {
                snap.cpu_temp_c = Some(temp);
            }
        }
        if let Some(raw_e) = self.read_msr(MSR_PKG_ENERGY_STAT) {
            let now = Instant::now();
            let cur = raw_e as u32;
            if let Some((prev, prev_t)) = self.last_energy {
                let dt = now.duration_since(prev_t).as_secs_f64();
                if dt > 0.1 {
                    let delta = cur.wrapping_sub(prev) as f64;
                    let watts = (delta * self.energy_unit) / dt;
                    if watts.is_finite() && (0.0..=300.0).contains(&watts) {
                        snap.cpu_power_w = Some(watts as f32);
                    }
                }
            }
            self.last_energy = Some((cur, now));
        }
    }
}

impl Drop for PawnIoAmd {
    fn drop(&mut self) {
        unsafe {
            if !self.pci_mutex.is_null() {
                CloseHandle(self.pci_mutex);
            }
            (self.fn_close)(self.handle);
            FreeLibrary(self.module);
        }
    }
}

// ---- PDH CPU Clock (% Processor Performance) ----
struct PdhCpuClock {
    query: isize,
    counter: isize,
}

impl PdhCpuClock {
    fn open() -> Option<Self> {
        unsafe {
            let mut query: isize = 0;
            if PdhOpenQueryW(ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let path: Vec<u16> = r"\Processor Information(_Total)\% Processor Performance"
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let mut counter: isize = 0;
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            let _ = PdhCollectQueryData(query);
            Some(Self { query, counter })
        }
    }

    fn read_ghz(&self, base_clock_ghz: f32) -> Option<f32> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut val: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
            if PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, ptr::null_mut(), &mut val)
                == 0
            {
                let pct = val.Anonymous.doubleValue as f32;
                if pct.is_finite() && pct > 5.0 && pct < 180.0 {
                    return Some((base_clock_ghz * (pct / 100.0)).clamp(0.8, 6.50));
                }
            }
            None
        }
    }
}

impl Drop for PdhCpuClock {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

pub struct TelemetryCollector {
    cpu_badge: String,
    base_clock_ghz: f32,
    nvml: Option<NvmlReader>,
    pawn: Option<PawnIoAmd>,
    pdh_clock: Option<PdhCpuClock>,
    prev_cpu_times: Option<(u64, u64, u64)>,
    prev_net: Option<(u64, u64, Instant)>,
    cpu_hist: VecDeque<f32>,
    gpu_hist: VecDeque<f32>,
    last_good_cpu_temp: Option<f32>,
    last_good_cpu_w: Option<f32>,
}

impl TelemetryCollector {
    pub fn new(root: &Path) -> Self {
        let (cpu_badge, base_clock_ghz) = detect_cpu_identity();
        let mut s = Self {
            cpu_badge,
            base_clock_ghz,
            nvml: NvmlReader::open(),
            pawn: PawnIoAmd::open(root),
            pdh_clock: PdhCpuClock::open(),
            prev_cpu_times: None,
            prev_net: None,
            cpu_hist: VecDeque::with_capacity(HISTORY_LEN + 2),
            gpu_hist: VecDeque::with_capacity(HISTORY_LEN + 2),
            last_good_cpu_temp: None,
            last_good_cpu_w: None,
        };
        // Prime deltas
        let _ = s.sample_cpu_load();
        let _ = s.sample_net();
        if let Some(p) = &mut s.pawn {
            let mut dummy = TelemetrySnapshot::default();
            p.sample(&mut dummy);
        }
        s
    }

    pub fn has_pawnio(&self) -> bool {
        self.pawn.is_some()
    }

    pub fn has_nvml(&self) -> bool {
        self.nvml.is_some()
    }

    pub fn sample(&mut self) -> TelemetrySnapshot {
        let mut snap = TelemetrySnapshot {
            cpu_name: self.cpu_badge.clone(),
            cpu_temp_c: self.last_good_cpu_temp,
            cpu_power_w: self.last_good_cpu_w,
            cpu_load_pct: self.sample_cpu_load(),
            cpu_clock_ghz: self
                .pdh_clock
                .as_ref()
                .and_then(|c| c.read_ghz(self.base_clock_ghz))
                .unwrap_or(self.base_clock_ghz),
            cpu_temp_history: Vec::new(),
            cpu_peak_temp: None,
            gpu_name: "GPU".into(),
            gpu_temp_c: None,
            gpu_load_pct: 0.0,
            gpu_vram_used_gb: 0.0,
            gpu_vram_total_gb: 16.0,
            gpu_power_w: 0.0,
            gpu_fan_pct: 0,
            gpu_clock_mhz: 0,
            gpu_temp_history: Vec::new(),
            ram_used_gb: 0.0,
            ram_total_gb: 32.0,
            ram_pct: 0.0,
            disk_c_pct: 0.0,
            disk_c_free_gb: 0.0,
            net_rx_mb_s: 0.0,
            net_tx_mb_s: 0.0,
        };

        if let Some(p) = &mut self.pawn {
            p.sample(&mut snap);
            if snap.cpu_temp_c.is_some() {
                self.last_good_cpu_temp = snap.cpu_temp_c;
            }
            if snap.cpu_power_w.is_some() {
                self.last_good_cpu_w = snap.cpu_power_w;
            }
        }
        if let Some(n) = &self.nvml {
            n.sample(&mut snap);
        }

        let (ram_used, ram_total, ram_pct) = sample_ram();
        snap.ram_used_gb = ram_used;
        snap.ram_total_gb = ram_total;
        snap.ram_pct = ram_pct;

        let (disk_pct, disk_free) = sample_disk_c();
        snap.disk_c_pct = disk_pct;
        snap.disk_c_free_gb = disk_free;

        let (rx, tx) = self.sample_net();
        snap.net_rx_mb_s = rx;
        snap.net_tx_mb_s = tx;

        // Update 60s sparkline history
        let cpu_val = snap.cpu_temp_c.unwrap_or(snap.cpu_load_pct);
        if self.cpu_hist.len() >= HISTORY_LEN {
            self.cpu_hist.pop_front();
        }
        self.cpu_hist.push_back(cpu_val);
        snap.cpu_temp_history = self.cpu_hist.iter().copied().collect();
        if snap.cpu_temp_c.is_some() {
            snap.cpu_peak_temp = self.cpu_hist.iter().copied().reduce(f32::max);
        }

        let gpu_val = snap.gpu_temp_c.unwrap_or(snap.gpu_load_pct);
        if self.gpu_hist.len() >= HISTORY_LEN {
            self.gpu_hist.pop_front();
        }
        self.gpu_hist.push_back(gpu_val);
        snap.gpu_temp_history = self.gpu_hist.iter().copied().collect();

        snap
    }

    fn sample_cpu_load(&mut self) -> f32 {
        unsafe {
            let mut idle = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let mut kernel = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let mut user = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
                return 0.0;
            }
            let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | (f.dwLowDateTime as u64);
            let cur = (ft(idle), ft(kernel), ft(user));
            let load = if let Some(prev) = self.prev_cpu_times {
                let d_idle = cur.0.saturating_sub(prev.0);
                let d_total = cur.1.saturating_sub(prev.1) + cur.2.saturating_sub(prev.2);
                if d_total > 0 {
                    (((d_total.saturating_sub(d_idle)) as f64 / d_total as f64) * 100.0) as f32
                } else {
                    0.0
                }
            } else {
                0.0
            };
            self.prev_cpu_times = Some(cur);
            load.clamp(0.0, 100.0)
        }
    }

    fn sample_net(&mut self) -> (f32, f32) {
        unsafe {
            let mut table: *mut MIB_IF_TABLE2 = ptr::null_mut();
            if GetIfTable2(&mut table) != 0 || table.is_null() {
                return (0.0, 0.0);
            }
            let count = (*table).NumEntries as usize;
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
            let mut rx = 0u64;
            let mut tx = 0u64;
            for r in rows {
                // Physical Ethernet/Wi-Fi adapters only (skip loopback & virtual filters)
                if r.OperStatus == IfOperStatusUp
                    && (r.Type == 6 || r.Type == 71)
                    && r.InterfaceAndOperStatusFlags._bitfield & 0x01 != 0
                {
                    rx = rx.saturating_add(r.InOctets);
                    tx = tx.saturating_add(r.OutOctets);
                }
            }
            FreeMibTable(table as *const c_void);

            let now = Instant::now();
            let rates = if let Some((prx, ptx, pt)) = self.prev_net {
                let dt = now.duration_since(pt).as_secs_f64();
                if dt > 0.1 {
                    let drx = rx.saturating_sub(prx) as f64 / (1024.0 * 1024.0) / dt;
                    let dtx = tx.saturating_sub(ptx) as f64 / (1024.0 * 1024.0) / dt;
                    (drx as f32, dtx as f32)
                } else {
                    (0.0, 0.0)
                }
            } else {
                (0.0, 0.0)
            };
            self.prev_net = Some((rx, tx, now));
            rates
        }
    }
}

fn sample_ram() -> (f32, f32, f32) {
    unsafe {
        let mut st: MEMORYSTATUSEX = std::mem::zeroed();
        st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut st) != 0 && st.ullTotalPhys > 0 {
            let total = st.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            let used = (st.ullTotalPhys.saturating_sub(st.ullAvailPhys)) as f64
                / (1024.0 * 1024.0 * 1024.0);
            let pct = (used / total) * 100.0;
            return (used as f32, total as f32, pct as f32);
        }
    }
    (0.0, 32.0, 0.0)
}

fn sample_disk_c() -> (f32, f32) {
    let root: Vec<u16> = "C:\\\0".encode_utf16().collect();
    unsafe {
        let mut avail = 0u64;
        let mut total = 0u64;
        let mut free = 0u64;
        if GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) != 0 && total > 0 {
            let used = total.saturating_sub(free);
            let pct = (used as f64 / total as f64 * 100.0) as f32;
            let free_gb = (free as f64 / (1024.0 * 1024.0 * 1024.0)) as f32;
            return (pct, free_gb);
        }
    }
    (0.0, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_badge_shortens_amd_and_intel_strings() {
        assert_eq!(format_cpu_badge("AMD Ryzen 7 9800X3D 8-Core Processor"), "9800X3D");
        assert_eq!(format_cpu_badge("Intel(R) Core(TM) i9-14900K"), "i9-14900K");
        assert_eq!(format_cpu_badge("AMD Ryzen 9 7950X3D 16-Core Processor"), "7950X3D");
    }

    #[test]
    fn gpu_badge_shortens_nvidia_names() {
        assert_eq!(format_gpu_badge("NVIDIA GeForce RTX 5080"), "RTX 5080");
        assert_eq!(format_gpu_badge("NVIDIA GeForce RTX 4090"), "RTX 4090");
        assert_eq!(format_gpu_badge(""), "GPU");
    }
}
