//! Native WinUSB driver for TURZX / Turing Smart Screen 8.8" (VID 0x1CBE, PID 0x0088).
//! Implements the verified 512-byte DES-CBC command protocol, ZLP-safe 1024-byte IN reads,
//! and dual-layer hardware composition (CMD 121 H.264 background + CMD 102 RGBA PNG overlay).

use cbc::cipher::{BlockEncryptMut, KeyIvInit};
use chrono::{Local, Timelike};
use des::Des;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows_sys::Win32::Devices::Usb::{
    WinUsb_FlushPipe, WinUsb_Free, WinUsb_Initialize, WinUsb_ReadPipe, WinUsb_SetPipePolicy,
    WinUsb_WritePipe, PIPE_TRANSFER_TIMEOUT, WINUSB_INTERFACE_HANDLE,
};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

type DesCbcEnc = cbc::Encryptor<Des>;

const DES_KEY: &[u8; 8] = b"slv3tuzx";
const EP_OUT: u8 = 0x01;
const EP_IN: u8 = 0x81;
const DEFAULT_H264_CHUNK_SIZE: usize = 202_752;

// WinUSB device interface GUIDs to search (USBDevice class + generic WinUSB/USB device GUIDs)
const GUID_WINUSB_CLASS: GUID = GUID {
    data1: 0x88bae032,
    data2: 0x5a81,
    data3: 0x49f0,
    data4: [0xbc, 0x3d, 0xa4, 0xff, 0x13, 0x82, 0x16, 0xd6],
};
const GUID_DEVINTERFACE_USB_DEVICE: GUID = GUID {
    data1: 0xa5dcbf10,
    data2: 0x6530,
    data3: 0x11d2,
    data4: [0x90, 0x1f, 0x00, 0xc0, 0x4f, 0xb9, 0x51, 0xed],
};

// Command IDs (verified against TURZX 0x1CBE:0x0088 firmware)
pub const CMD_SYNC: u8 = 10;
pub const CMD_RESTART: u8 = 11;
pub const CMD_BRIGHTNESS: u8 = 14;
pub const CMD_FRAME_RATE: u8 = 15;
pub const CMD_GET_H264_CHUNK_SIZE: u8 = 17;
pub const CMD_UPLOAD_PNG: u8 = 102;
pub const CMD_START_LOCAL_VIDEO: u8 = 110;
pub const CMD_STOP_LOCAL_VIDEO: u8 = 111;
pub const CMD_LOCAL_VIDEO_STATUS: u8 = 112;
pub const CMD_PLAY_H264_CHUNK: u8 = 121;
pub const CMD_GET_STREAM_STATUS: u8 = 122;
pub const CMD_STOP_STREAM: u8 = 123;

// Minimal valid 480x1920 fully-transparent RGBA PNG (color type 6) used to clear overlay
const CLEAR_PNG_480X1920_HEAD: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
    0x52, 0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x07, 0x80, 0x08, 0x06, 0x00, 0x00, 0x00, 0x16,
    0xf0, 0x84, 0xf5, 0x00, 0x00, 0x00, 0x01, 0x73, 0x52, 0x47, 0x42, 0x00, 0xae, 0xce, 0x1c,
    0xe9, 0x00, 0x00, 0x00, 0x04, 0x67, 0x41, 0x4d, 0x41, 0x00, 0x00, 0xb1, 0x8f, 0x0b, 0xfc,
    0x61, 0x05, 0x00, 0x00, 0x00, 0x09, 0x70, 0x48, 0x59, 0x73, 0x00, 0x00, 0x0e, 0xc3, 0x00,
    0x00, 0x0e, 0xc3, 0x01, 0xc7, 0x6f, 0xa8, 0x64, 0x00, 0x00, 0x0e, 0x0c, 0x49, 0x44, 0x41,
    0x54, 0x78, 0x5e, 0xed, 0xc1, 0x01, 0x0d, 0x00, 0x00, 0x00, 0xc2, 0xa0, 0xf7, 0x4f, 0x6d,
    0x0f, 0x07, 0x14, 0x00, 0x00, 0x00, 0x00,
];
const CLEAR_PNG_480X1920_TAIL: &[u8] = &[
    0x00, 0xf0, 0x66, 0x4a, 0xc8, 0x00, 0x01, 0x11, 0x9d, 0x82, 0x0a, 0x00, 0x00, 0x00, 0x00,
    0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

pub fn build_transparent_480x1920_png() -> Vec<u8> {
    let mut out = Vec::with_capacity(
        CLEAR_PNG_480X1920_HEAD.len() + 3568 + CLEAR_PNG_480X1920_TAIL.len(),
    );
    out.extend_from_slice(CLEAR_PNG_480X1920_HEAD);
    out.resize(CLEAR_PNG_480X1920_HEAD.len() + 3568, 0);
    out.extend_from_slice(CLEAR_PNG_480X1920_TAIL);
    out
}

pub fn build_command_packet(cmd: u8, configure: impl FnOnce(&mut [u8; 504])) -> [u8; 512] {
    let mut plain = [0u8; 504];
    plain[0] = cmd;
    plain[2] = 0x1A;
    plain[3] = 0x6D;
    let now = Local::now();
    let ms_midnight = now.num_seconds_from_midnight() * 1000 + (now.nanosecond() / 1_000_000);
    plain[4..8].copy_from_slice(&ms_midnight.to_le_bytes());
    configure(&mut plain);

    let enc = DesCbcEnc::new(DES_KEY.into(), DES_KEY.into());
    let mut cipher_buf = plain;
    // 504 is an exact multiple of 8 (63 blocks); encrypt in place with NoPadding
    let _ = enc.encrypt_padded_mut::<cipher::block_padding::NoPadding>(&mut cipher_buf, 504);

    let mut packet = [0u8; 512];
    packet[..504].copy_from_slice(&cipher_buf);
    packet[510] = 0xA1;
    packet[511] = 0x1A;
    packet
}

/// Enumerate present WinUSB device interface paths matching VID_1CBE&PID_0088.
pub fn find_turzx_device_path() -> Option<String> {
    // Try specific WinUSB class GUID first, then USB device interface GUID, then all classes
    for (guid, flags) in [
        (Some(&GUID_WINUSB_CLASS), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE),
        (
            Some(&GUID_DEVINTERFACE_USB_DEVICE),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        ),
        (None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE | DIGCF_ALLCLASSES),
    ] {
        if let Some(p) = enum_interfaces_for_vid_pid(guid, flags, "vid_1cbe&pid_0088") {
            return Some(p);
        }
    }
    None
}

fn enum_interfaces_for_vid_pid(
    guid: Option<&GUID>,
    flags: u32,
    needle: &str,
) -> Option<String> {
    unsafe {
        let dev_info = SetupDiGetClassDevsW(
            guid.map_or(ptr::null(), |g| g as *const GUID),
            ptr::null(),
            ptr::null_mut(),
            flags,
        );
        if dev_info == INVALID_HANDLE_VALUE as isize {
            return None;
        }
        let mut idx = 0u32;
        let mut found = None;
        let interface_guid = guid.copied().unwrap_or(GUID_WINUSB_CLASS);

        loop {
            let mut if_data: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            if_data.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            let ok = SetupDiEnumDeviceInterfaces(
                dev_info,
                ptr::null(),
                &interface_guid,
                idx,
                &mut if_data,
            );
            if ok == 0 {
                break;
            }
            idx += 1;

            let mut req_size = 0u32;
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &if_data,
                ptr::null_mut(),
                0,
                &mut req_size,
                ptr::null_mut(),
            );
            if req_size == 0 || req_size > 4096 {
                continue;
            }
            let mut buf = vec![0u8; req_size as usize];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &if_data,
                detail,
                req_size,
                ptr::null_mut(),
                ptr::null_mut(),
            ) != 0
            {
                let path_ptr = &(*detail).DevicePath as *const u16;
                let max_u16 = (req_size as usize - 4) / 2;
                let slice = std::slice::from_raw_parts(path_ptr, max_u16);
                let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                let path = String::from_utf16_lossy(&slice[..len]);
                if path.to_ascii_lowercase().contains(needle) {
                    found = Some(path);
                    break;
                }
            }
        }
        SetupDiDestroyDeviceInfoList(dev_info);
        found
    }
}

pub struct TurzxPanel {
    file_handle: HANDLE,
    usb_handle: WINUSB_INTERFACE_HANDLE,
    pub h264_chunk_size: usize,
    pub firmware_name: String,
}

unsafe impl Send for TurzxPanel {}

impl Drop for TurzxPanel {
    fn drop(&mut self) {
        unsafe {
            if !self.usb_handle.is_null() {
                WinUsb_Free(self.usb_handle);
            }
            if !self.file_handle.is_null() && self.file_handle != INVALID_HANDLE_VALUE {
                CloseHandle(self.file_handle);
            }
        }
    }
}

impl TurzxPanel {
    pub fn open() -> Result<Self, String> {
        let path = find_turzx_device_path()
            .ok_or_else(|| "TURZX 8.8 (VID_1CBE&PID_0088) nao encontrado no WinUSB".to_string())?;
        Self::open_path(&path)
    }

    pub fn open_path(path: &str) -> Result<Self, String> {
        let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(Some(0)).collect();
        unsafe {
            let file_handle = CreateFileW(
                wide.as_ptr(),
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            );
            if file_handle == INVALID_HANDLE_VALUE || file_handle.is_null() {
                let err = GetLastError();
                return Err(format!(
                    "Falha ao abrir {} (CreateFileW err={}; feche o TURZX.exe primeiro)",
                    path, err
                ));
            }

            let mut usb_handle: WINUSB_INTERFACE_HANDLE = ptr::null_mut();
            if WinUsb_Initialize(file_handle, &mut usb_handle) == 0 {
                let err = GetLastError();
                CloseHandle(file_handle);
                return Err(format!("WinUsb_Initialize falhou (err={})", err));
            }

            let timeout_out: u32 = 2500;
            let timeout_in: u32 = 1500;
            WinUsb_SetPipePolicy(
                usb_handle,
                EP_OUT,
                PIPE_TRANSFER_TIMEOUT,
                4,
                &timeout_out as *const u32 as *const _,
            );
            WinUsb_SetPipePolicy(
                usb_handle,
                EP_IN,
                PIPE_TRANSFER_TIMEOUT,
                4,
                &timeout_in as *const u32 as *const _,
            );
            WinUsb_FlushPipe(usb_handle, EP_IN);
            WinUsb_FlushPipe(usb_handle, EP_OUT);

            let mut panel = Self {
                file_handle,
                usb_handle,
                h264_chunk_size: DEFAULT_H264_CHUNK_SIZE,
                firmware_name: String::new(),
            };

            panel.drain_in_pipe();
            panel.sync_handshake()?;
            Ok(panel)
        }
    }

    fn drain_in_pipe(&mut self) {
        unsafe {
            let short_timeout: u32 = 80;
            WinUsb_SetPipePolicy(
                self.usb_handle,
                EP_IN,
                PIPE_TRANSFER_TIMEOUT,
                4,
                &short_timeout as *const u32 as *const _,
            );
            let mut buf = [0u8; 1024];
            for _ in 0..4 {
                let mut read = 0u32;
                let ok = WinUsb_ReadPipe(
                    self.usb_handle,
                    EP_IN,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut read,
                    ptr::null_mut(),
                );
                if ok == 0 || read == 0 {
                    break;
                }
            }
            let normal_timeout: u32 = 1500;
            WinUsb_SetPipePolicy(
                self.usb_handle,
                EP_IN,
                PIPE_TRANSFER_TIMEOUT,
                4,
                &normal_timeout as *const u32 as *const _,
            );
        }
    }

    /// Send command packet + optional payload in one transfer, then read up to 1024 bytes
    /// so any trailing USB Zero-Length Packet (ZLP) after a 512-byte reply is consumed cleanly.
    pub fn transfer(&mut self, packet: &[u8; 512], payload: Option<&[u8]>) -> Result<Vec<u8>, String> {
        let mut full = Vec::with_capacity(512 + payload.map_or(0, |p| p.len()));
        full.extend_from_slice(packet);
        if let Some(p) = payload {
            full.extend_from_slice(p);
        }

        unsafe {
            let mut written = 0u32;
            let ok = WinUsb_WritePipe(
                self.usb_handle,
                EP_OUT,
                full.as_ptr(),
                full.len() as u32,
                &mut written,
                ptr::null_mut(),
            );
            if ok == 0 {
                return Err(format!("WinUsb_WritePipe falhou (err={})", GetLastError()));
            }

            // Read 1024 bytes (consumes 512-byte reply + ZLP cleanly without stalling IN pipe)
            let mut reply = vec![0u8; 1024];
            let mut read = 0u32;
            let ok = WinUsb_ReadPipe(
                self.usb_handle,
                EP_IN,
                reply.as_mut_ptr(),
                reply.len() as u32,
                &mut read,
                ptr::null_mut(),
            );
            if ok == 0 {
                return Err(format!("WinUsb_ReadPipe falhou (err={})", GetLastError()));
            }
            reply.truncate(read as usize);
            Ok(reply)
        }
    }

    pub fn sync_handshake(&mut self) -> Result<(), String> {
        let pkt = build_command_packet(CMD_SYNC, |_| {});
        let mut last_err = String::new();
        for attempt in 0..3 {
            match self.transfer(&pkt, None) {
                Ok(resp) if resp.len() >= 2 && resp[0] == CMD_SYNC => {
                    // Extract ASCII firmware name if present (e.g., "turzx_00...")
                    let ascii: String = resp
                        .iter()
                        .skip(8)
                        .take_while(|&&b| (0x20..=0x7E).contains(&b))
                        .map(|&b| b as char)
                        .collect();
                    self.firmware_name = if ascii.is_empty() {
                        "turzx_0088".to_string()
                    } else {
                        ascii
                    };
                    return Ok(());
                }
                Ok(resp) => {
                    last_err = format!(
                        "sync reply inesperado (tentativa {}, len={}, head={:02x?})",
                        attempt + 1,
                        resp.len(),
                        &resp[..resp.len().min(8)]
                    );
                    self.drain_in_pipe();
                    thread::sleep(Duration::from_millis(120));
                }
                Err(e) => {
                    last_err = e;
                    thread::sleep(Duration::from_millis(120));
                }
            }
        }
        Err(last_err)
    }

    pub fn set_brightness(&mut self, percent: u8) -> Result<(), String> {
        let clamped = percent.min(100);
        let raw = ((clamped as f32) * 1.02).round().min(102.0) as u8;
        let pkt = build_command_packet(CMD_BRIGHTNESS, |p| {
            p[8] = raw;
        });
        let _ = self.transfer(&pkt, None)?;
        Ok(())
    }

    pub fn set_frame_rate(&mut self, fps: u8) -> Result<(), String> {
        let pkt = build_command_packet(CMD_FRAME_RATE, |p| {
            p[8] = fps.clamp(1, 60);
        });
        let _ = self.transfer(&pkt, None)?;
        Ok(())
    }

    pub fn send_png_overlay(&mut self, png_bytes: &[u8]) -> Result<(), String> {
        let sz = png_bytes.len() as u32;
        let pkt = build_command_packet(CMD_UPLOAD_PNG, |p| {
            p[8..12].copy_from_slice(&sz.to_be_bytes());
        });
        let _ = self.transfer(&pkt, Some(png_bytes))?;
        Ok(())
    }

    pub fn clear_overlay(&mut self) -> Result<(), String> {
        let clear = build_transparent_480x1920_png();
        self.send_png_overlay(&clear)
    }

    /// Initialize panel for dual-layer H.264 video + RGBA PNG overlay streaming.
    /// Follows verified safe sequence: 10 -> 110(name) -> 111 -> 112 -> 14 -> 102(clear) -> 15 -> 17.
    /// Never writes flash/settings (no CMD 13 / 125).
    pub fn prepare_video_mode(&mut self, brightness: u8, report_fps: u8) -> Result<(), String> {
        // 110: start local playback with non-empty name (clears framebuffer safely in memory)
        let name = b"usr/data/standby.h264";
        let pkt_110 = build_command_packet(CMD_START_LOCAL_VIDEO, |p| {
            p[8..12].copy_from_slice(&(name.len() as u32).to_be_bytes());
            p[16..16 + name.len()].copy_from_slice(name);
        });
        let _ = self.transfer(&pkt_110, None);

        // 111: stop local playback immediately
        let pkt_111 = build_command_packet(CMD_STOP_LOCAL_VIDEO, |_| {});
        let _ = self.transfer(&pkt_111, None);

        // 112: poll local playback status
        let pkt_112 = build_command_packet(CMD_LOCAL_VIDEO_STATUS, |_| {});
        let _ = self.transfer(&pkt_112, None);

        // 14: set brightness
        self.set_brightness(brightness)?;

        // 102: transparent overlay
        self.clear_overlay()?;

        // 15: report target FPS (slightly above stream FPS keeps decoder queue drained)
        self.set_frame_rate(report_fps)?;

        // 17: query H.264 block size
        let pkt_17 = build_command_packet(CMD_GET_H264_CHUNK_SIZE, |_| {});
        if let Ok(resp) = self.transfer(&pkt_17, None) {
            if resp.len() >= 12 {
                let negotiated = u32::from_be_bytes([resp[8], resp[9], resp[10], resp[11]]) as usize;
                if negotiated > 0 && negotiated <= 1024 * 1024 {
                    self.h264_chunk_size = negotiated;
                } else {
                    self.h264_chunk_size = DEFAULT_H264_CHUNK_SIZE;
                }
            }
        }
        Ok(())
    }

    pub fn send_h264_block(&mut self, block: &[u8], is_last: bool) -> Result<(), String> {
        let sz = block.len() as u32;
        let pkt = build_command_packet(CMD_PLAY_H264_CHUNK, |p| {
            p[8..12].copy_from_slice(&sz.to_be_bytes());
            if is_last {
                p[12] = 1;
            }
        });
        let _ = self.transfer(&pkt, Some(block))?;
        Ok(())
    }

    pub fn query_queue_depth(&mut self) -> Result<u8, String> {
        let pkt = build_command_packet(CMD_GET_STREAM_STATUS, |_| {});
        let resp = self.transfer(&pkt, None)?;
        Ok(if resp.len() > 8 { resp[8] } else { 0 })
    }

    pub fn wait_for_queue_room(&mut self, max_depth: u8) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            let depth = self.query_queue_depth()?;
            if depth <= max_depth {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(30));
        }
    }

    pub fn stop_stream_cleanly(&mut self) {
        let pkt_123 = build_command_packet(CMD_STOP_STREAM, |_| {});
        let _ = self.transfer(&pkt_123, None);
        let _ = self.set_frame_rate(30);
    }

    pub fn restart_panel(&mut self) {
        let pkt_11 = build_command_packet(CMD_RESTART, |_| {});
        let _ = self.transfer(&pkt_11, None);
    }
}

/// Split an Annex-B H.264 stream into individual Access Units (pictures) so each CMD 121 block
/// holds one picture (or capped at max_block_size), preventing ring-buffer stalls.
pub fn split_h264_access_units(data: &[u8], max_block_size: usize) -> Vec<Vec<u8>> {
    // Find all 4-byte Annex-B start codes (00 00 00 01)
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 4 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1 {
            let nal_type = data[i + 4] & 0x1F;
            starts.push((i, nal_type));
            i += 4;
        } else {
            i += 1;
        }
    }
    if starts.is_empty() {
        return data
            .chunks(max_block_size.max(16384))
            .map(|c| c.to_vec())
            .collect();
    }

    // Group SPS(7)+PPS(8)+SEI(6)+IDR(5) together as one keyframe AU; each non-IDR slice(1) as its own AU
    let mut aus: Vec<Vec<u8>> = Vec::new();
    let mut cur_start = starts[0].0;
    let mut have_vcl = false;

    for idx in 0..starts.len() {
        let (pos, nal_type) = starts[idx];
        let is_vcl = nal_type == 1 || nal_type == 5;
        let is_header = nal_type == 7 || nal_type == 8 || nal_type == 6 || nal_type == 9;

        if idx > 0 && have_vcl && (is_vcl || is_header) {
            push_split_chunks(&mut aus, &data[cur_start..pos], max_block_size);
            cur_start = pos;
            have_vcl = false;
        }
        if is_vcl {
            have_vcl = true;
        }
    }
    if cur_start < data.len() {
        push_split_chunks(&mut aus, &data[cur_start..], max_block_size);
    }
    aus
}

fn push_split_chunks(out: &mut Vec<Vec<u8>>, slice: &[u8], max_block: usize) {
    if slice.is_empty() {
        return;
    }
    if slice.len() <= max_block {
        out.push(slice.to_vec());
    } else {
        for c in slice.chunks(max_block) {
            out.push(c.to_vec());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_packet_is_512_bytes_with_trailer() {
        let pkt = build_command_packet(CMD_SYNC, |_| {});
        assert_eq!(pkt.len(), 512);
        assert_eq!(pkt[510], 0xA1);
        assert_eq!(pkt[511], 0x1A);
    }

    #[test]
    fn transparent_png_has_valid_header_and_iend() {
        let png = build_transparent_480x1920_png();
        assert_eq!(&png[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        assert_eq!(&png[png.len() - 8..], &[b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]);
    }
}
