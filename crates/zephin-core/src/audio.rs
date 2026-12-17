//! 常驻低延迟提示音播放器（winmm waveOut 持续静音流 + 软件混音）。
//!
//! 背景：蓝牙耳机 / 部分声卡在空闲后启动音频流需要数百毫秒，短提示音（约 0.157s）开头会被吞掉，
//! 表现为"单次复制/粘贴/滚轮没声音，快速连按第二下才有声音"。这里在首次使用时打开一个持续的
//! waveOut 输出流、空闲时持续写静音保持音频链路处于热状态；提示音请求到达后直接混入下一个缓冲，
//! 不附加任何预卷延迟，也不会丢音。
//!
//! 注意：为了保持音频流热状态，该线程在进程生命周期内持续向默认输出设备写静音。

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::core::{PSTR, PCWSTR};
use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
    waveOutWrite, PlaySoundW, HWAVEOUT, WAVEHDR, WAVE_FORMAT_PCM, WAVEFORMATEX, WAVE_MAPPER,
    WHDR_DONE, CALLBACK_NULL, SND_MEMORY, SND_NODEFAULT, SND_SYNC,
};

const BUFFER_COUNT: usize = 3;
const MAX_ACTIVE_SOUNDS: usize = 16;

static ENGINE_TX: OnceLock<Mutex<Sender<Vec<u8>>>> = OnceLock::new();

/// 提前启动常驻播放线程并打开输出流，让音频链路进入热状态（应在进程启动时调用一次）。
pub fn warmup() {
    let _ = engine_tx();
}

/// 播放一段 WAV 数据（立即混入当前输出流，不做任何预热延迟）。
pub fn play_wav_bytes(bytes: impl Into<Vec<u8>>) {
    let bytes = bytes.into();
    if let Ok(tx) = engine_tx().lock() {
        let _ = tx.send(bytes);
    }
}

fn engine_tx() -> &'static Mutex<Sender<Vec<u8>>> {
    ENGINE_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let _ = std::thread::Builder::new()
            .name("zephin-audio-out".into())
            .spawn(move || run_engine(rx));
        Mutex::new(tx)
    })
}

struct ActiveSound {
    samples: Vec<i16>,
    pos: usize,
}

struct OutputStream {
    handle: HWAVEOUT,
    rate: u32,
    channels: usize,
    frames: usize,
    buffers: Vec<Vec<i16>>,
    headers: Box<[WAVEHDR]>,
}

impl OutputStream {
    fn open() -> Option<Self> {
        // 常见共享 PCM 格式，逐个尝试
        for (rate, channels) in [(48_000u32, 2usize), (44_100, 2), (48_000, 1), (44_100, 1)] {
            let block_align = (channels * 2) as u16;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: channels as u16,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * block_align as u32,
                nBlockAlign: block_align,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let mut handle = HWAVEOUT(std::ptr::null_mut());
            let result = unsafe {
                waveOutOpen(
                    Some(&mut handle),
                    WAVE_MAPPER,
                    &format,
                    None,
                    None,
                    CALLBACK_NULL,
                )
            };
            if result != 0 || handle.0.is_null() {
                continue;
            }
            let frames = (rate as usize / 100).clamp(256, 1024);
            let sample_len = frames * channels;
            let byte_len = (sample_len * 2) as u32;
            let mut buffers: Vec<Vec<i16>> = (0..BUFFER_COUNT).map(|_| vec![0i16; sample_len]).collect();
            let mut headers: Vec<WAVEHDR> = (0..BUFFER_COUNT)
                .map(|i| WAVEHDR {
                    lpData: PSTR(buffers[i].as_mut_ptr() as *mut u8),
                    dwBufferLength: byte_len,
                    ..Default::default()
                })
                .collect();
            // 固定地址：headers 与 buffers 不再扩容
            let mut ok = true;
            let size = std::mem::size_of::<WAVEHDR>() as u32;
            for header in headers.iter_mut() {
                let ptr = header as *mut WAVEHDR;
                let r = unsafe { waveOutPrepareHeader(handle, ptr, size) };
                if r != 0 {
                    ok = false;
                    break;
                }
                let w = unsafe { waveOutWrite(handle, ptr, size) };
                if w != 0 {
                    ok = false;
                    break;
                }
            }
            if !ok {
                unsafe {
                    let _ = waveOutReset(handle);
                    for header in headers.iter_mut() {
                        let _ = waveOutUnprepareHeader(handle, header as *mut WAVEHDR, size);
                    }
                    let _ = waveOutClose(handle);
                }
                continue;
            }
            return Some(Self {
                handle,
                rate,
                channels,
                frames,
                buffers,
                headers: headers.into_boxed_slice(),
            });
        }
        None
    }

    fn run(&mut self, rx: &Receiver<Vec<u8>>) {
        let size = std::mem::size_of::<WAVEHDR>() as u32;
        let mut active: VecDeque<ActiveSound> = VecDeque::new();
        loop {
            while let Ok(bytes) = rx.try_recv() {
                if let Some(samples) = decode_wav(&bytes, self.rate, self.channels) {
                    if !samples.is_empty() {
                        if active.len() >= MAX_ACTIVE_SOUNDS {
                            active.pop_front();
                        }
                        active.push_back(ActiveSound { samples, pos: 0 });
                    }
                }
            }
            active.retain(|s| s.pos < s.samples.len());
            let mut wrote_any = false;
            for i in 0..self.headers.len() {
                let header_ptr = (&mut self.headers[i]) as *mut WAVEHDR;
                // 安全读取 packed 结构体字段
                let flags = unsafe { std::ptr::addr_of!((*header_ptr).dwFlags).read_unaligned() };
                if flags & WHDR_DONE == 0 {
                    continue;
                }
                unsafe {
                    let _ = waveOutUnprepareHeader(self.handle, header_ptr, size);
                }
                mix_buffer(
                    &mut self.buffers[i],
                    &mut active,
                    self.frames,
                    self.channels,
                );
                unsafe {
                    let _ = waveOutPrepareHeader(self.handle, header_ptr, size);
                    let _ = waveOutWrite(self.handle, header_ptr, size);
                }
                wrote_any = true;
            }
            if !wrote_any {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

impl Drop for OutputStream {
    fn drop(&mut self) {
        let size = std::mem::size_of::<WAVEHDR>() as u32;
        unsafe {
            let _ = waveOutReset(self.handle);
            for i in 0..self.headers.len() {
                let ptr = (&mut self.headers[i]) as *mut WAVEHDR;
                let _ = waveOutUnprepareHeader(self.handle, ptr, size);
            }
            let _ = waveOutClose(self.handle);
        }
    }
}

fn run_engine(rx: Receiver<Vec<u8>>) {
    if let Some(mut stream) = OutputStream::open() {
        stream.run(&rx);
        return;
    }
    // 打开失败时退化为播放内存 WAV（同步阻塞在本线程，不影响调用方）
    while let Ok(mut bytes) = rx.recv() {
        while let Ok(next) = rx.try_recv() {
            bytes = next;
        }
        if bytes.len() >= 12 {
            unsafe {
                let _ = PlaySoundW(
                    PCWSTR(bytes.as_ptr() as *const u16),
                    None,
                    SND_MEMORY | SND_SYNC | SND_NODEFAULT,
                );
            }
        }
    }
}

fn mix_buffer(out: &mut [i16], active: &mut VecDeque<ActiveSound>, frames: usize, channels: usize) {
    out.fill(0);
    if active.is_empty() {
        return;
    }
    let mut acc = vec![0i32; frames * channels];
    for sound in active.iter_mut() {
        let remaining = sound.samples.len().saturating_sub(sound.pos) / channels;
        if remaining == 0 {
            continue;
        }
        let take = remaining.min(frames) * channels;
        for (dst, src) in acc.iter_mut().zip(&sound.samples[sound.pos..sound.pos + take]) {
            *dst += *src as i32;
        }
        sound.pos += take;
    }
    for (dst, v) in out.iter_mut().zip(acc.iter()) {
        *dst = (*v).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    }
}

/// 把任意常见 PCM/浮点 WAV 解码并重采样为 `dst_rate` / `dst_channels` 的 i16 采样。
pub(crate) fn decode_wav(bytes: &[u8], dst_rate: u32, dst_channels: usize) -> Option<Vec<i16>> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut fmt: Option<(u16, usize, u32, usize, usize)> = None; // tag, ch, rate, bits, block_align
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        let body_start = pos + 8;
        let body_end = body_start.checked_add(size)?;
        if body_end > bytes.len() {
            return None;
        }
        let body = &bytes[body_start..body_end];
        if id == b"fmt " && size >= 16 {
            let mut tag = u16::from_le_bytes([body[0], body[1]]);
            let channels = u16::from_le_bytes([body[2], body[3]]) as usize;
            let rate = u32::from_le_bytes(body[4..8].try_into().ok()?);
            let block_align = u16::from_le_bytes([body[12], body[13]]) as usize;
            let bits = u16::from_le_bytes([body[14], body[15]]) as usize;
            if tag == 0xFFFE && size >= 26 {
                // WAVE_FORMAT_EXTENSIBLE：子格式 GUID 前 2 字节
                tag = u16::from_le_bytes([body[24], body[25]]);
            }
            fmt = Some((tag, channels, rate, bits, block_align));
        } else if id == b"data" {
            data = Some(body);
        }
        pos = body_end + (size & 1);
    }
    let (tag, src_channels, src_rate, bits, block_align) = fmt?;
    let data = data?;
    if src_channels == 0 || src_rate == 0 || dst_channels == 0 || dst_rate == 0 {
        return None;
    }
    if tag != WAVE_FORMAT_PCM as u16 && tag != 3 {
        return None;
    }
    if bits == 0 || bits % 8 != 0 {
        return None;
    }
    let bytes_per_sample = bits / 8;
    let block = if block_align >= src_channels * bytes_per_sample {
        block_align
    } else {
        src_channels * bytes_per_sample
    };
    let src_frames = data.len() / block;
    if src_frames == 0 {
        return None;
    }
    let read_sample = |frame: usize, ch: usize| -> f32 {
        let off = frame * block + ch * bytes_per_sample;
        match (tag, bits) {
            (3, 32) => f32::from_le_bytes(data[off..off + 4].try_into().unwrap()),
            (3, 64) => f64::from_le_bytes(data[off..off + 8].try_into().unwrap()) as f32,
            (_, 8) => (data[off] as i16 - 128) as f32 / 128.0,
            (_, 16) => i16::from_le_bytes([data[off], data[off + 1]]) as f32 / 32768.0,
            (_, 24) => {
                let raw = (data[off] as i32) | ((data[off + 1] as i32) << 8) | ((data[off + 2] as i32) << 16);
                let signed = (raw << 8) >> 8;
                signed as f32 / 8_388_608.0
            }
            (_, 32) => i32::from_le_bytes(data[off..off + 4].try_into().unwrap()) as f32 / 2_147_483_648.0,
            _ => 0.0,
        }
    };
    let out_frames = ((src_frames as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let mut out = Vec::with_capacity(out_frames * dst_channels);
    for out_idx in 0..out_frames {
        let src_pos = out_idx as f64 * src_rate as f64 / dst_rate as f64;
        let i0 = (src_pos.floor() as usize).min(src_frames - 1);
        let i1 = (i0 + 1).min(src_frames - 1);
        let frac = (src_pos - i0 as f64) as f32;
        for out_ch in 0..dst_channels {
            let src_ch = if src_channels == 1 {
                0
            } else {
                out_ch.min(src_channels - 1)
            };
            let s0 = read_sample(i0, src_ch);
            let s1 = read_sample(i1, src_ch);
            let v = s0 + (s1 - s0) * frac;
            out.push((v.clamp(-1.0, 1.0) * 32767.0).round() as i16);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生成 16bit 单/双声道 PCM WAV 片段
    fn test_wav(rate: u32, channels: u16, frames: usize) -> Vec<u8> {
        let block_align = channels * 2;
        let data_len = frames * block_align as usize;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * block_align as u32).to_le_bytes());
        out.extend_from_slice(&(block_align as u16).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data_len as u32).to_le_bytes());
        for i in 0..frames {
            let sample = if i % 2 == 0 { 10000i16 } else { -10000i16 };
            for _ in 0..channels {
                out.extend_from_slice(&sample.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn decodes_pcm16_and_resamples_to_stereo() {
        let wav = test_wav(44_100, 1, 441); // 10ms 单声道
        let decoded = decode_wav(&wav, 48_000, 2).expect("decode");
        assert_eq!(decoded.len(), 480 * 2);
        assert!(decoded[0] == 10000 || decoded[0] == -10000);
        // 双声道应复制单声道内容
        assert_eq!(decoded[0], decoded[1]);
        assert_eq!(decoded[2], decoded[3]);
    }

    #[test]
    fn rejects_invalid_wav() {
        assert!(decode_wav(b"not a wav", 48_000, 2).is_none());
        assert!(decode_wav(b"RIFF\0\0\0\0WAVE", 48_000, 2).is_none());
    }
}
