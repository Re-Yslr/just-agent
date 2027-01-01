//! 内置通知音：纯 Rust 合成 16-bit PCM 单声道 WAV，以及 Windows 原生异步播放。
//!
//! # 合成设计
//!
//! 每个音效由若干「音符」（[`Voice`]）叠加：正弦基频 + 泛音（[`Partial`]）经指数衰减包络、
//! 线性起音/收尾（避免爆音）后混合，再整体归一化到 98% 满幅（[`PEAK_SCALE`]），最后乘以音量。
//! 全程无随机数、无时间/系统依赖，同样的 `(kind, volume)` 永远得到相同的字节。
//!
//! | 音效 | 时长 | 听感设计 |
//! | --- | --- | --- |
//! | `Alert` | 480 ms | 轻快上行三音 E5 → G#5 → B5（659.25 / 830.61 / 987.77 Hz），带少量二次泛音 |
//! | `Bell` | 850 ms | 880 Hz 钟声：基音 + 2 倍/2.76 倍/5.4 倍非谐泛音与低八度共鸣，指数衰减 |
//! | `Chime` | 720 ms | 柔和上行三音 A5 → D6 → E6（880 / 1174.66 / 1318.51 Hz），较慢起音 |
//! | `Fault` | 440 ms | 低沉双短音，分别从 311 Hz、247 Hz 下滑到 233 Hz、185 Hz，带奇次泛音 |

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::DesktopError;

/// 合成 WAV 使用的采样率（Hz）。
pub const SAMPLE_RATE: u32 = 44_100;
/// 合成 WAV 的声道数（单声道）。
pub const CHANNELS: u16 = 1;
/// 合成 WAV 的位深（16-bit 有符号 PCM）。
pub const BITS_PER_SAMPLE: u16 = 16;

/// 标准 PCM WAV 头长度（字节）。
const WAV_HEADER_BYTES: usize = 44;
/// 归一化峰值：98% 满幅，留 2% 余量避免后端重采样/混音时削波。
const PEAK_SCALE: f32 = 0.98;

/// 内置合成音类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundKind {
    /// 轻快上行提示音：会话完成（默认）。
    #[default]
    Alert,
    /// 钟声/泛音衰减：等待授权或等待回答（默认）。
    Bell,
    /// 柔和上行铃音：备用音效，可在偏好里为任意事件选用。
    Chime,
    /// 低沉下滑双短音：会话出错/异常终止（默认）。
    Fault,
}

impl SoundKind {
    /// 四个内置音效，顺序固定（Alert、Bell、Chime、Fault）。
    pub const ALL: [SoundKind; 4] = [Self::Alert, Self::Bell, Self::Chime, Self::Fault];

    /// 中文标签（供设置页单选使用）。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Alert => "提示音 Alert（轻快上行）",
            Self::Bell => "钟声 Bell（泛音衰减）",
            Self::Chime => "铃音 Chime（柔和上行）",
            Self::Fault => "错误音 Fault（低沉下滑）",
        }
    }

    /// 该音效合成后的 WAV 时长（毫秒，不含文件头）。
    pub const fn duration_ms(self) -> u32 {
        match self {
            Self::Alert => 480,
            Self::Bell => 850,
            Self::Chime => 720,
            Self::Fault => 440,
        }
    }
}

/// 把任意音量输入归一化到 `0.0..=1.0`：NaN 视为默认满音量 `1.0`，其余夹取（+∞ → 1.0，−∞ → 0.0）。
pub fn normalize_volume(volume: f32) -> f32 {
    if volume.is_nan() { 1.0 } else { volume.clamp(0.0, 1.0) }
}

#[derive(Clone, Copy)]
struct Partial {
    ratio: f32,
    amp: f32,
}

#[derive(Clone, Copy)]
struct Voice {
    start_s: f32,
    dur_s: f32,
    freq_from: f32,
    freq_to: f32,
    gain: f32,
    /// 指数衰减速率（1/s）：振幅 = e^(-decay * t)。
    decay: f32,
    attack_s: f32,
    release_s: f32,
    partials: &'static [Partial],
}

const PARTIALS_SOFT: &[Partial] = &[Partial { ratio: 1.0, amp: 1.0 }, Partial { ratio: 2.0, amp: 0.28 }];
const PARTIALS_BELL: &[Partial] = &[
    Partial { ratio: 0.5, amp: 0.18 },
    Partial { ratio: 1.0, amp: 0.55 },
    Partial { ratio: 2.0, amp: 0.30 },
    Partial { ratio: 2.76, amp: 0.22 },
    Partial { ratio: 5.40, amp: 0.10 },
];
const PARTIALS_CHIME: &[Partial] =
    &[Partial { ratio: 1.0, amp: 1.0 }, Partial { ratio: 2.0, amp: 0.18 }, Partial { ratio: 3.0, amp: 0.07 }];
const PARTIALS_FAULT: &[Partial] =
    &[Partial { ratio: 1.0, amp: 1.0 }, Partial { ratio: 3.0, amp: 0.30 }, Partial { ratio: 5.0, amp: 0.12 }];

/// Alert：E5 → G#5 → B5 三个短音依次上行（每个 150 ms，间隔 20 ms），尾音后留 70 ms 静音。
const VOICES_ALERT: &[Voice] = &[
    Voice {
        start_s: 0.000,
        dur_s: 0.150,
        freq_from: 659.25,
        freq_to: 659.25,
        gain: 1.0,
        decay: 5.0,
        attack_s: 0.004,
        release_s: 0.020,
        partials: PARTIALS_SOFT,
    },
    Voice {
        start_s: 0.130,
        dur_s: 0.150,
        freq_from: 830.61,
        freq_to: 830.61,
        gain: 1.0,
        decay: 5.0,
        attack_s: 0.004,
        release_s: 0.020,
        partials: PARTIALS_SOFT,
    },
    Voice {
        start_s: 0.260,
        dur_s: 0.150,
        freq_from: 987.77,
        freq_to: 987.77,
        gain: 1.0,
        decay: 5.0,
        attack_s: 0.004,
        release_s: 0.020,
        partials: PARTIALS_SOFT,
    },
];

/// Bell：880 Hz 单次敲击，非谐泛音 + 指数衰减，780 ms 发声后留 70 ms 静音。
const VOICES_BELL: &[Voice] = &[Voice {
    start_s: 0.000,
    dur_s: 0.780,
    freq_from: 880.0,
    freq_to: 880.0,
    gain: 1.0,
    decay: 4.2,
    attack_s: 0.002,
    release_s: 0.050,
    partials: PARTIALS_BELL,
}];

/// Chime：A5 → D6 → E6 柔和三音错开 160 ms 叠加，最后一声在 640 ms 结束，留 80 ms 静音。
const VOICES_CHIME: &[Voice] = &[
    Voice {
        start_s: 0.000,
        dur_s: 0.320,
        freq_from: 880.0,
        freq_to: 880.0,
        gain: 1.0,
        decay: 6.0,
        attack_s: 0.006,
        release_s: 0.030,
        partials: PARTIALS_CHIME,
    },
    Voice {
        start_s: 0.160,
        dur_s: 0.320,
        freq_from: 1174.66,
        freq_to: 1174.66,
        gain: 1.0,
        decay: 6.0,
        attack_s: 0.006,
        release_s: 0.030,
        partials: PARTIALS_CHIME,
    },
    Voice {
        start_s: 0.320,
        dur_s: 0.320,
        freq_from: 1318.51,
        freq_to: 1318.51,
        gain: 1.0,
        decay: 6.0,
        attack_s: 0.006,
        release_s: 0.030,
        partials: PARTIALS_CHIME,
    },
];

/// Fault：两个低沉下滑短音（311→233 Hz、247→185 Hz），第二声在 340 ms 结束，留 100 ms 静音。
const VOICES_FAULT: &[Voice] = &[
    Voice {
        start_s: 0.000,
        dur_s: 0.150,
        freq_from: 311.13,
        freq_to: 233.08,
        gain: 1.0,
        decay: 1.5,
        attack_s: 0.004,
        release_s: 0.020,
        partials: PARTIALS_FAULT,
    },
    Voice {
        start_s: 0.170,
        dur_s: 0.170,
        freq_from: 246.94,
        freq_to: 185.00,
        gain: 1.0,
        decay: 1.5,
        attack_s: 0.004,
        release_s: 0.020,
        partials: PARTIALS_FAULT,
    },
];

fn voices_for(kind: SoundKind) -> &'static [Voice] {
    match kind {
        SoundKind::Alert => VOICES_ALERT,
        SoundKind::Bell => VOICES_BELL,
        SoundKind::Chime => VOICES_CHIME,
        SoundKind::Fault => VOICES_FAULT,
    }
}

/// 渲染成 16-bit PCM 采样（未编码 WAV 头）。
fn render_samples(kind: SoundKind, volume: f32) -> Vec<i16> {
    let sr = SAMPLE_RATE as f32;
    // 采样数由整数毫秒精确推导，保证不同平台/浮点误差下长度一致。
    let total_samples = (kind.duration_ms() as u64 * SAMPLE_RATE as u64 / 1000) as usize;
    let mut mix = vec![0.0_f32; total_samples];

    for voice in voices_for(kind) {
        let start = (voice.start_s * sr).round() as usize;
        let len = (voice.dur_s * sr).round() as usize;
        let mut phase = 0.0_f32;
        for i in 0..len {
            let idx = start + i;
            if idx >= total_samples {
                break;
            }
            let t = i as f32 / sr;
            let progress = if len > 1 { i as f32 / (len - 1) as f32 } else { 1.0 };
            // 指数滑音：freq_from → freq_to。
            let freq = voice.freq_from * (voice.freq_to / voice.freq_from).powf(progress);
            phase += std::f32::consts::TAU * freq / sr;
            let mut wave = 0.0_f32;
            for partial in voice.partials {
                wave += partial.amp * (phase * partial.ratio).sin();
            }
            let attack = (t / voice.attack_s).min(1.0);
            let release = ((voice.dur_s - t) / voice.release_s).clamp(0.0, 1.0);
            let decay = (-voice.decay * t).exp();
            mix[idx] += wave * voice.gain * attack * release * decay;
        }
    }

    let peak = mix.iter().fold(0.0_f32, |acc, s| acc.max(s.abs()));
    let normalize = if peak > 0.0 { 1.0 / peak } else { 0.0 };
    let gain = normalize_volume(volume) * PEAK_SCALE;
    mix.iter().map(|s| (s * normalize * gain * 32767.0).round().clamp(-32768.0, 32767.0) as i16).collect()
}

/// 编码为标准 44 字节头的 PCM WAV（RIFF/WAVE/fmt /data）。
fn encode_wav(samples: &[i16]) -> Vec<u8> {
    let data_bytes = samples.len() * 2;
    let mut wav = Vec::with_capacity(WAV_HEADER_BYTES + data_bytes);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data_bytes) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes()); // wFormatTag = PCM
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(
        &(SAMPLE_RATE * u32::from(CHANNELS) * u32::from(BITS_PER_SAMPLE / 8)).to_le_bytes(),
    );
    wav.extend_from_slice(&(CHANNELS * (BITS_PER_SAMPLE / 8)).to_le_bytes());
    wav.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

/// 合成一个完整 WAV 文件（16-bit PCM，单声道，44.1 kHz）。
///
/// * `volume` 先经 [`normalize_volume`] 夹取：`0.0`（以及负数）→ 全静音但仍返回合法 WAV；
///   `1.0`（以及大于 1 的值）→ 峰值 98% 满幅、不削波；NaN 视为 `1.0`。
/// * 采样振幅严格随音量线性缩放（同一音效下 `peak(0.5) ≈ peak(1.0) / 2`）。
/// * 纯函数、确定性：同一 `(kind, volume)` 永远返回相同字节；首尾采样均为 0，尾部有 ≥60 ms 静音。
pub fn synth_wav(kind: SoundKind, volume: f32) -> Vec<u8> {
    encode_wav(&render_samples(kind, volume))
}

/// 播放期间必须保持有效的 WAV 缓冲：`PlaySoundW(SND_MEMORY | SND_ASYNC)` 在调用返回后仍会读取它。
/// 下一次播放时旧 buffer 在 `PlaySoundW` 返回（旧声音被停止）之后才被替换，因此不会提前释放。
#[cfg(windows)]
static PLAYBACK_BUFFER: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// 同步合成、异步播放一个内置通知音。
///
/// * 在 Windows 上合成 WAV 后调用 `PlaySoundW(ptr, NULL, SND_MEMORY | SND_ASYNC | SND_NODEFAULT)`；
///   函数立即返回，不阻塞调用线程。缓冲保存在静态 `Mutex` 中直到下一次播放/进程退出。
/// * 同一进程内再次播放会打断上一段声音（`PlaySound` 的固有语义）。
/// * 播放不可用（无声卡、音频服务异常等）时返回 [`DesktopError::SoundPlayback`]，不 panic。
/// * 非 Windows 目标返回 [`DesktopError::PlatformUnsupported`]（合成 [`synth_wav`] 仍可用）。
///
/// 真实发声属于需要人工/真机验证的项（见 README「未自动测试」）；单元测试只覆盖合成部分。
pub fn play_sound(kind: SoundKind, volume: f32) -> Result<(), DesktopError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

        let wav = synth_wav(kind, volume);
        // 毒化时继续使用内部值：播放缓冲没有跨调用不变量，不需要因 panic 传播而永久失效。
        let mut guard = PLAYBACK_BUFFER.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // SAFETY: `wav` 与 `guard` 里的旧 buffer 在调用期间都有效；SND_ASYNC 播放期间新 buffer 会
        // 存入静态 guard 保持存活；PlaySoundW 同步停止上一段声音后才返回，随后才替换旧 buffer。
        let ok = unsafe {
            PlaySoundW(wav.as_ptr().cast(), std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT)
        };
        if ok == 0 {
            // SAFETY: GetLastError 紧跟在失败的 PlaySoundW 之后读取，中间没有其它 Win32 调用。
            let code = unsafe { GetLastError() };
            return Err(DesktopError::SoundPlayback { api: "PlaySoundW", code });
        }
        *guard = Some(wav);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (kind, volume);
        Err(DesktopError::PlatformUnsupported("play_sound（原生声音播放）"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(wav: &[u8]) -> Vec<i16> {
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[36..40], b"data");
        wav[WAV_HEADER_BYTES..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
    }

    fn peak(samples: &[i16]) -> i32 {
        samples.iter().map(|s| i32::from(*s).abs()).max().unwrap_or(0)
    }

    #[test]
    fn wav_header_is_valid_pcm_mono_16bit_44k() {
        for kind in SoundKind::ALL {
            let wav = synth_wav(kind, 1.0);
            let data_bytes = pcm(&wav).len() * 2;
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize, wav.len() - 8);
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[12..16], b"fmt ");
            assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
            assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1);
            assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), CHANNELS);
            assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), SAMPLE_RATE);
            assert_eq!(
                u32::from_le_bytes(wav[28..32].try_into().unwrap()),
                SAMPLE_RATE * u32::from(CHANNELS) * u32::from(BITS_PER_SAMPLE / 8)
            );
            assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), CHANNELS * 2);
            assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), BITS_PER_SAMPLE);
            assert_eq!(&wav[36..40], b"data");
            assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize, data_bytes);
            assert_eq!(wav.len(), WAV_HEADER_BYTES + data_bytes);
        }
    }

    #[test]
    fn durations_are_250_to_900_ms_and_headers_agree() {
        for kind in SoundKind::ALL {
            let ms = kind.duration_ms();
            assert!((250..=900).contains(&ms), "{kind:?} 时长 {ms} ms 超出 250–900 ms");
            let wav = synth_wav(kind, 1.0);
            let expected_samples = (u64::from(ms) * u64::from(SAMPLE_RATE) / 1000) as usize;
            assert_eq!(wav.len(), WAV_HEADER_BYTES + expected_samples * 2);
            let samples = pcm(&wav);
            let actual_ms = samples.len() as f64 * 1000.0 / f64::from(SAMPLE_RATE);
            assert!((actual_ms - f64::from(ms)).abs() < 0.001);
        }
    }

    #[test]
    fn four_kinds_produce_audibly_different_bytes() {
        let all: Vec<Vec<u8>> = SoundKind::ALL.iter().map(|k| synth_wav(*k, 1.0)).collect();
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(all[i], all[j], "{:?} 与 {:?} 合成结果相同", SoundKind::ALL[i], SoundKind::ALL[j]);
            }
        }
    }

    #[test]
    fn synthesis_is_deterministic() {
        for kind in SoundKind::ALL {
            assert_eq!(synth_wav(kind, 0.7), synth_wav(kind, 0.7));
        }
    }

    #[test]
    fn volume_zero_is_valid_wav_and_completely_silent() {
        for kind in SoundKind::ALL {
            let loud = synth_wav(kind, 1.0);
            let silent = synth_wav(kind, 0.0);
            assert_eq!(silent, synth_wav(kind, -2.0), "负音量应夹到静音");
            assert_eq!(silent.len(), loud.len());
            assert_eq!(&silent[..WAV_HEADER_BYTES], &loud[..WAV_HEADER_BYTES]);
            assert!(pcm(&silent).iter().all(|s| *s == 0), "{kind:?} 在音量 0 时不是全静音");
            assert!(peak(&pcm(&loud)) > 0);
        }
    }

    #[test]
    fn amplitude_scales_linearly_with_volume_without_clipping() {
        for kind in SoundKind::ALL {
            let full = peak(&pcm(&synth_wav(kind, 1.0)));
            let half = peak(&pcm(&synth_wav(kind, 0.5)));
            let quarter = peak(&pcm(&synth_wav(kind, 0.25)));
            // 满音量 98% 满幅：接近满幅但不触顶、不削波。
            assert!((31_000..=32_112).contains(&full), "{kind:?} 满音量峰值 {full} 不在 98% 满幅附近");
            assert!((i32::from(i16::MAX) - full) > 600, "{kind:?} 满音量缺少余量");
            assert!((full - 2 * half).abs() <= 2, "{kind:?} 半音量峰值 {half} 不是满音量一半（{full}）");
            assert!((full - 4 * quarter).abs() <= 4, "{kind:?} 四分之一音量峰值 {quarter} 不成比例");
            // 超过 1.0 与 NaN 按 1.0 处理。
            assert_eq!(synth_wav(kind, 5.0), synth_wav(kind, 1.0));
            assert_eq!(synth_wav(kind, f32::NAN), synth_wav(kind, 1.0));
        }
    }

    #[test]
    fn every_kind_has_real_wave_energy_and_clean_edges() {
        for kind in SoundKind::ALL {
            let samples = pcm(&synth_wav(kind, 1.0));
            assert_eq!(samples[0], 0, "{kind:?} 首个采样应为 0（无起音爆音）");
            assert_eq!(*samples.last().unwrap(), 0, "{kind:?} 末个采样应为 0");
            let tail_ms = 40usize;
            let tail_len = tail_ms * SAMPLE_RATE as usize / 1000;
            assert!(
                samples[samples.len() - tail_len..].iter().all(|s| *s == 0),
                "{kind:?} 尾部 {tail_ms} ms 应为静音"
            );
            let distinct: std::collections::BTreeSet<i16> = samples.iter().copied().collect();
            assert!(distinct.len() > 100, "{kind:?} 只有 {} 种采样值，疑似占位音", distinct.len());
            let energy: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
            let rms = (energy / samples.len() as f64).sqrt();
            assert!(rms > 2_000.0, "{kind:?} RMS {rms:.0} 过低，听感可能过轻");
        }
    }

    #[test]
    fn labels_are_non_empty_chinese() {
        for kind in SoundKind::ALL {
            assert!(!kind.label().is_empty());
            assert!(kind.duration_ms() >= 250);
        }
    }
}
