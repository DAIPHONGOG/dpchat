//! Bộ thu âm giọng nói dùng chung cho cả 3 nền tảng (Zalo · LINE · Telegram):
//! - Thu âm micro PCM không chặn UI bằng `cpal` (hỗ trợ F32 / I16 / U16, tự gộp mono).
//! - Tính sóng âm biên độ thời gian thực (`bars` thang 0..31) và thời lượng đang ghi.
//! - Khi bấm Gửi: ghi tệp WAV 16-bit PCM rồi nén nền siêu nhanh qua `bin/ffmpeg.exe`:
//!   - Zalo & LINE: `.m4a` (AAC 64 kbps mono 44.1 kHz, `faststart`).
//!   - Telegram: `.ogg` (Opus 32 kbps mono 48 kHz) + bitstream `waveform` 5-bit chuẩn Telegram.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAX_RECORD_SECS: u64 = 300;
const UI_WAVE_BARS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceTarget {
    Zalo,
    Line,
    Telegram,
}

#[derive(Clone, Debug, Default)]
pub struct RecordingSnapshot {
    pub active: bool,
    pub target: Option<VoiceTarget>,
    pub elapsed_ms: u64,
    pub bars: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct RecordedAudio {
    pub wav_path: PathBuf,
    pub duration_ms: u64,
    pub waveform_5bit: Vec<u8>,
}

struct SharedCapture {
    sample_rate: u32,
    samples: Vec<i16>,
    bars: Vec<u8>,
    bar_peak: f32,
    bar_count: usize,
}

struct ActiveRecorder {
    target: VoiceTarget,
    started_at: Instant,
    stop_flag: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedCapture>>,
    join: Option<std::thread::JoinHandle<()>>,
}

static RECORDER: OnceLock<Mutex<Option<ActiveRecorder>>> = OnceLock::new();

fn recorder_slot() -> &'static Mutex<Option<ActiveRecorder>> {
    RECORDER.get_or_init(|| Mutex::new(None))
}

fn push_mono_sample(st: &mut SharedCapture, mono_f32: f32) {
    let clamped = mono_f32.clamp(-1.0, 1.0);
    let max_samples = (st.sample_rate as usize).saturating_mul(MAX_RECORD_SECS as usize);
    if st.samples.len() < max_samples {
        st.samples.push((clamped * i16::MAX as f32) as i16);
    }
    let abs = clamped.abs();
    if abs > st.bar_peak {
        st.bar_peak = abs;
    }
    st.bar_count += 1;
    let chunk = (st.sample_rate as usize / 12).max(1200);
    if st.bar_count >= chunk {
        let lvl = ((st.bar_peak.sqrt() * 31.0).round() as u8).clamp(2, 31);
        st.bars.push(lvl);
        if st.bars.len() > 200 {
            st.bars.remove(0);
        }
        st.bar_peak = 0.0;
        st.bar_count = 0;
    }
}

/// Bắt đầu ghi âm từ micro mặc định của máy tính cho nền tảng `target`.
pub fn start_recording(target: VoiceTarget) -> Result<(), String> {
    cancel_recording();

    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "Không tìm thấy micro đầu vào trên máy tính".to_string())?;
    let default_cfg = device
        .default_input_config()
        .map_err(|e| format!("Không đọc được cấu hình micro: {e}"))?;
    let sample_rate = default_cfg.sample_rate().max(8_000);
    let channels = default_cfg.channels().max(1) as usize;
    let sample_format = default_cfg.sample_format();
    let stream_cfg: cpal::StreamConfig = default_cfg.into();

    let stop_flag = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(Mutex::new(SharedCapture {
        sample_rate,
        samples: Vec::with_capacity(sample_rate as usize * 15),
        bars: Vec::with_capacity(64),
        bar_peak: 0.0,
        bar_count: 0,
    }));

    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
    let stop_bg = stop_flag.clone();
    let shared_bg = shared.clone();

    let join = std::thread::Builder::new()
        .name("dpchat-voice-rec".into())
        .spawn(move || {
            let err_fn = |err| {
                tracing::warn!(target: "dpchat::voice_rec", "cpal input error: {err}");
            };
            let stream_res = match sample_format {
                cpal::SampleFormat::F32 => {
                    let sh = shared_bg.clone();
                    device.build_input_stream(
                        stream_cfg,
                        move |data: &[f32], _| {
                            if let Ok(mut g) = sh.lock() {
                                for frame in data.chunks(channels) {
                                    let sum: f32 = frame.iter().copied().sum();
                                    push_mono_sample(&mut g, sum / frame.len().max(1) as f32);
                                }
                            }
                        },
                        err_fn,
                        None,
                    )
                }
                cpal::SampleFormat::I16 => {
                    let sh = shared_bg.clone();
                    device.build_input_stream(
                        stream_cfg,
                        move |data: &[i16], _| {
                            if let Ok(mut g) = sh.lock() {
                                for frame in data.chunks(channels) {
                                    let sum: f32 =
                                        frame.iter().map(|&s| s as f32 / 32768.0).sum();
                                    push_mono_sample(&mut g, sum / frame.len().max(1) as f32);
                                }
                            }
                        },
                        err_fn,
                        None,
                    )
                }
                cpal::SampleFormat::U16 => {
                    let sh = shared_bg.clone();
                    device.build_input_stream(
                        stream_cfg,
                        move |data: &[u16], _| {
                            if let Ok(mut g) = sh.lock() {
                                for frame in data.chunks(channels) {
                                    let sum: f32 = frame
                                        .iter()
                                        .map(|&s| (s as f32 - 32768.0) / 32768.0)
                                        .sum();
                                    push_mono_sample(&mut g, sum / frame.len().max(1) as f32);
                                }
                            }
                        },
                        err_fn,
                        None,
                    )
                }
                other => {
                    let _ = ready_tx.send(Err(format!(
                        "Định dạng mẫu micro không được hỗ trợ: {other:?}"
                    )));
                    return;
                }
            };

            let stream = match stream_res {
                Ok(s) => s,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("Không mở được luồng micro: {e}")));
                    return;
                }
            };
            if let Err(e) = stream.play() {
                let _ = ready_tx.send(Err(format!("Không khởi chạy được micro: {e}")));
                return;
            }
            let _ = ready_tx.send(Ok(()));

            let started = Instant::now();
            while !stop_bg.load(Ordering::Acquire) && started.elapsed().as_secs() < MAX_RECORD_SECS
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            drop(stream);
        })
        .map_err(|e| format!("Không tạo được luồng ghi âm: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(())) => {
            let mut slot = recorder_slot().lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(ActiveRecorder {
                target,
                started_at: Instant::now(),
                stop_flag,
                shared,
                join: Some(join),
            });
            Ok(())
        }
        Ok(Err(e)) => {
            stop_flag.store(true, Ordering::Release);
            let _ = join.join();
            Err(e)
        }
        Err(_) => {
            stop_flag.store(true, Ordering::Release);
            Err("Micro phản hồi quá chậm khi bắt đầu ghi âm".into())
        }
    }
}

/// Đọc trạng thái thu âm hiện tại cho UI vẽ đồng hồ & thanh sóng nhảy realtime.
pub fn snapshot() -> RecordingSnapshot {
    let slot = recorder_slot().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref active) = *slot else {
        return RecordingSnapshot::default();
    };
    let elapsed_ms = active.started_at.elapsed().as_millis() as u64;
    let bars = active
        .shared
        .lock()
        .map(|g| {
            let n = g.bars.len();
            if n <= UI_WAVE_BARS {
                g.bars.clone()
            } else {
                g.bars[n - UI_WAVE_BARS..].to_vec()
            }
        })
        .unwrap_or_default();
    RecordingSnapshot {
        active: true,
        target: Some(active.target),
        elapsed_ms,
        bars,
    }
}

/// Huỷ phiên ghi âm đang chạy và giải phóng micro ngay lập tức.
pub fn cancel_recording() {
    let prev = {
        let mut slot = recorder_slot().lock().unwrap_or_else(|e| e.into_inner());
        slot.take()
    };
    if let Some(mut rec) = prev {
        rec.stop_flag.store(true, Ordering::Release);
        if let Some(j) = rec.join.take() {
            let _ = j.join();
        }
    }
}

/// Kết thúc ghi âm, xuất tệp WAV PCM tạm + tính thời lượng & waveform 5-bit chuẩn Telegram.
pub fn finish_recording() -> Result<RecordedAudio, String> {
    let prev = {
        let mut slot = recorder_slot().lock().unwrap_or_else(|e| e.into_inner());
        slot.take()
    };
    let mut rec = prev.ok_or_else(|| "Không có phiên ghi âm nào đang chạy".to_string())?;
    rec.stop_flag.store(true, Ordering::Release);
    if let Some(j) = rec.join.take() {
        let _ = j.join();
    }

    let (sample_rate, samples, bars) = {
        let g = rec.shared.lock().unwrap_or_else(|e| e.into_inner());
        (g.sample_rate, g.samples.clone(), g.bars.clone())
    };
    if samples.len() < (sample_rate as usize / 4) {
        return Err("Đoạn ghi âm quá ngắn (cần ít nhất 0,3 giây)".into());
    }
    let duration_ms = ((samples.len() as u64) * 1000 / (sample_rate as u64).max(1)).max(300);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let wav_path = std::env::temp_dir().join(format!("dpchat_rec_{ts}.wav"));
    write_pcm_wav(&wav_path, sample_rate, &samples)?;
    let waveform_5bit = pack_telegram_waveform_5bit(&resample_bars(&bars, 100));
    Ok(RecordedAudio {
        wav_path,
        duration_ms,
        waveform_5bit,
    })
}

/// Ghi mẫu PCM 16-bit mono ra tệp WAV chuẩn RIFF.
pub fn write_pcm_wav(path: &Path, sample_rate: u32, samples: &[i16]) -> Result<(), String> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, &out).map_err(|e| format!("Không ghi được tệp WAV tạm: {e}"))
}

fn resample_bars(bars: &[u8], target_len: usize) -> Vec<u8> {
    if target_len == 0 {
        return Vec::new();
    }
    if bars.is_empty() {
        return vec![4u8; target_len];
    }
    let mut out = Vec::with_capacity(target_len);
    for i in 0..target_len {
        let src_i = (i * bars.len()) / target_len;
        out.push(bars[src_i.min(bars.len() - 1)].min(31));
    }
    out
}

/// Nén mảng giá trị sóng 0..=31 sang mảng byte 5-bit packed chuẩn `DocumentAttributeAudio.waveform` Telegram.
pub fn pack_telegram_waveform_5bit(bars: &[u8]) -> Vec<u8> {
    let total_bits = bars.len() * 5;
    let mut out = vec![0u8; total_bits.div_ceil(8)];
    for (idx, &v) in bars.iter().enumerate() {
        let val = (v & 0x1f) as u16;
        let bit_pos = idx * 5;
        let byte_idx = bit_pos / 8;
        let bit_off = bit_pos % 8;
        out[byte_idx] |= ((val << bit_off) & 0xff) as u8;
        if bit_off > 3 && byte_idx + 1 < out.len() {
            out[byte_idx + 1] |= (val >> (8 - bit_off)) as u8;
        }
    }
    out
}

/// Nén tệp WAV sang `.m4a` (AAC 64 kbps mono 44.1 kHz, faststart) dùng cho Zalo & LINE.
pub fn encode_m4a(wav_path: &Path) -> Result<PathBuf, String> {
    let out_path = wav_path.with_extension("m4a");
    let ffmpeg = crate::app::video_player::resolve_media_bin("ffmpeg");
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
    ])
    .arg(wav_path)
    .args([
        "-c:a",
        "aac",
        "-b:a",
        "64k",
        "-ac",
        "1",
        "-ar",
        "44100",
        "-movflags",
        "+faststart",
    ])
    .arg(&out_path);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .output()
        .map_err(|e| format!("Không chạy được ffmpeg để nén .m4a: {e}"))?;
    if !output.status.success() || !out_path.is_file() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Nén tin nhắn thoại .m4a thất bại: {}", stderr.trim()));
    }
    Ok(out_path)
}

/// Nén tệp WAV sang `.ogg` (Opus 32 kbps mono 48 kHz) chuẩn Telegram Voice Note.
pub fn encode_ogg_opus(wav_path: &Path) -> Result<PathBuf, String> {
    let out_path = wav_path.with_extension("ogg");
    let ffmpeg = crate::app::video_player::resolve_media_bin("ffmpeg");
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
    ])
    .arg(wav_path)
    .args([
        "-c:a",
        "libopus",
        "-b:a",
        "32k",
        "-vbr",
        "on",
        "-application",
        "voip",
        "-ac",
        "1",
        "-ar",
        "48000",
    ])
    .arg(&out_path);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .output()
        .map_err(|e| format!("Không chạy được ffmpeg để nén .ogg Opus: {e}"))?;
    if !output.status.success() || !out_path.is_file() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Nén tin nhắn thoại Telegram .ogg thất bại: {}",
            stderr.trim()
        ));
    }
    Ok(out_path)
}

pub fn format_rec_timer(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_waveform_5bit_roundtrips_100_samples() {
        let bars: Vec<u8> = (0..100).map(|i| (i % 32) as u8).collect();
        let packed = pack_telegram_waveform_5bit(&bars);
        assert_eq!(packed.len(), 63);
        for (idx, &expected) in bars.iter().enumerate() {
            let bit_pos = idx * 5;
            let byte_idx = bit_pos / 8;
            let bit_off = bit_pos % 8;
            let mut val = (packed[byte_idx] as u16) >> bit_off;
            if bit_off > 3 && byte_idx + 1 < packed.len() {
                val |= (packed[byte_idx + 1] as u16) << (8 - bit_off);
            }
            assert_eq!((val & 0x1f) as u8, expected);
        }
    }

    #[test]
    fn write_pcm_wav_produces_valid_riff_header() {
        let p = std::env::temp_dir().join(format!("dpchat_wav_test_{}.wav", std::process::id()));
        let samples = vec![0i16, 1200, -1200, 3000];
        write_pcm_wav(&p, 48_000, &samples).unwrap();
        let data = std::fs::read(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(&data[0..4], b"RIFF");
        assert_eq!(&data[8..12], b"WAVE");
        assert_eq!(data.len(), 44 + samples.len() * 2);
    }
}
