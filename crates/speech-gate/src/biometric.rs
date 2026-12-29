use anyhow::{bail, Result};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};
use sol_types::SpeakerIdentity;
use std::path::Path;
use uuid::Uuid;

pub const VOICEPRINT_DIM: usize = 32;

/// Local Biometric Voiceprint (32-dim spectral envelope + formant-band + ZCR + pitch distribution).
/// Runs in <2 ms on CPU with 0 MB VRAM (#11, #603, #604).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Voiceprint {
    pub label: String,
    pub embedding: [f32; VOICEPRINT_DIM],
    pub sample_rate: u32,
}

impl Voiceprint {
    pub fn extract(samples: &[f32], sample_rate: u32, label: impl Into<String>) -> Result<Self> {
        if samples.len() < 1024 {
            bail!("Audio segment too short for biometric voiceprint extraction");
        }
        let fft_size = 512;
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(fft_size);

        let mut band_acc = [0.0_f64; 28];
        let mut frames = 0_usize;
        let mut zcr_acc = 0.0_f64;
        let mut centroid_acc = 0.0_f64;
        let mut rms_acc = 0.0_f64;
        let mut flatness_acc = 0.0_f64;

        let peak = samples.iter().fold(0.0_f32, |acc, &x| acc.max(x.abs()));
        if peak < 0.0008 {
            bail!(
                "Ingen mikrofonsignal upptäcktes (peak={:.6}). Kontrollera att mikrofonen inte är mutad i Windows eller på headsetet.",
                peak
            );
        }
        // Adaptive gain-invariant voiced threshold so quieter HD Audio mics still enroll cleanly
        let voiced_rms_thresh = (peak as f64 * 0.14).clamp(0.0008, 0.012);
        let half = fft_size / 2;
        let mut pos = 0;
        while pos + fft_size <= samples.len() {
            let slice = &samples[pos..pos + fft_size];
            let rms = (slice.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>() / fft_size as f64).sqrt();
            if rms > voiced_rms_thresh {
                let mut buf: Vec<Complex<f32>> = slice
                    .iter()
                    .enumerate()
                    .map(|(i, &s)| {
                        let w = 0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / fft_size as f32).cos());
                        Complex::new(s * w, 0.0)
                    })
                    .collect();
                fft.process(&mut buf);

                let mags: Vec<f64> = buf[1..half].iter().map(|c| c.norm() as f64 + 1e-9).collect();
                let total_mag: f64 = mags.iter().sum();
                let log_mean: f64 = mags.iter().map(|m| m.ln()).sum::<f64>() / mags.len() as f64;
                let arith_mean = total_mag / mags.len() as f64;
                flatness_acc += log_mean.exp() / arith_mean.max(1e-9);

                let weighted_bin: f64 = mags.iter().enumerate().map(|(i, m)| (i as f64) * m).sum();
                centroid_acc += (weighted_bin / total_mag.max(1e-9)) / half as f64;

                // Log-spaced 28-band spectral profile (captures speaker vocal tract timbre)
                for b in 0..28 {
                    let lo = ((b as f64 / 28.0).powf(1.8) * (mags.len() - 1) as f64) as usize;
                    let hi = ((((b + 1) as f64 / 28.0).powf(1.8) * (mags.len() - 1) as f64) as usize)
                        .max(lo + 1)
                        .min(mags.len());
                    let mean_e: f64 = mags[lo..hi].iter().sum::<f64>() / (hi - lo) as f64;
                    band_acc[b] += mean_e.ln();
                }

                let zcr = slice.windows(2).filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0)).count() as f64
                    / fft_size as f64;
                zcr_acc += zcr;
                rms_acc += rms;
                frames += 1;
            }
            pos += fft_size / 2;
        }

        if frames == 0 {
            bail!("No voiced frames detected in audio segment");
        }

        let mut emb = [0.0_f32; VOICEPRINT_DIM];
        let f = frames as f64;
        // Mean-center the log spectrum so recording volume does not bias similarity
        let band_mean: f64 = band_acc.iter().map(|v| v / f).sum::<f64>() / 28.0;
        for b in 0..28 {
            emb[b] = ((band_acc[b] / f) - band_mean) as f32;
        }
        emb[28] = (centroid_acc / f) as f32 * 4.0;
        emb[29] = (zcr_acc / f) as f32 * 6.0;
        emb[30] = (flatness_acc / f) as f32 * 3.0;
        emb[31] = ((rms_acc / f).ln().clamp(-6.0, 0.0) as f32) * 0.2;

        // L2 normalize
        let norm = emb.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
        for x in &mut emb {
            *x /= norm;
        }

        Ok(Self {
            label: label.into(),
            embedding: emb,
            sample_rate,
        })
    }

    pub fn cosine_similarity(&self, other: &Voiceprint) -> f32 {
        self.embedding
            .iter()
            .zip(other.embedding.iter())
            .map(|(a, b)| a * b)
            .sum()
    }
}

/// Manages Biometric Owner Voice Lock (#603) + RAM-only Temporary Guest Voiceprints (#604).
/// CRITICAL SAFETY RULE: Never auto-enrolls from Sol's TTS `VOICE.wav`!
pub struct BiometricVoiceLock {
    owner: Option<Voiceprint>,
    guests_ram_only: Vec<(Uuid, Voiceprint)>,
    similarity_threshold: f32,
}

impl BiometricVoiceLock {
    pub fn new(similarity_threshold: f32) -> Self {
        Self {
            owner: None,
            guests_ram_only: Vec::new(),
            similarity_threshold,
        }
    }

    pub fn load_owner_from(&mut self, path: impl AsRef<Path>) -> Result<bool> {
        let p = path.as_ref();
        if !p.exists() {
            return Ok(false);
        }
        let data = std::fs::read_to_string(p)?;
        let vp: Voiceprint = serde_json::from_str(&data)?;
        self.owner = Some(vp);
        Ok(true)
    }

    pub fn enroll_owner(&mut self, samples: &[f32], sr: u32, save_path: Option<&Path>) -> Result<()> {
        let vp = Voiceprint::extract(samples, sr, "owner")?;
        if let Some(p) = save_path {
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(p, serde_json::to_string_pretty(&vp)?)?;
        }
        self.owner = Some(vp);
        Ok(())
    }

    /// Capture a RAM-only temporary guest voiceprint (#604). Never written to disk!
    pub fn introduce_guest_ram_only(&mut self, name: impl Into<String>, samples: &[f32], sr: u32) -> Result<Uuid> {
        let vp = Voiceprint::extract(samples, sr, name)?;
        let sid = Uuid::new_v4();
        self.guests_ram_only.push((sid, vp));
        Ok(sid)
    }

    /// Immediately wipe all temporary guest voiceprints from RAM (#604)
    pub fn end_guest_mode(&mut self) {
        self.guests_ram_only.clear();
    }

    pub fn has_active_guests(&self) -> bool {
        !self.guests_ram_only.is_empty()
    }

    pub fn has_enrolled_owner(&self) -> bool {
        self.owner.is_some()
    }

    /// Identify live speaker against owner & RAM-only guest profiles
    pub fn verify_speaker(&self, live_samples: &[f32], sr: u32) -> (SpeakerIdentity, f32) {
        let Ok(probe) = Voiceprint::extract(live_samples, sr, "probe") else {
            return (SpeakerIdentity::Unknown, 0.0);
        };
        // If owner hasn't enrolled their own mic voice yet, allow owner in soft onboarding mode
        let Some(owner_vp) = &self.owner else {
            return (SpeakerIdentity::Owner, 1.0);
        };

        let owner_sim = owner_vp.cosine_similarity(&probe);
        let mut best_guest: Option<(&Uuid, &str, f32)> = None;
        for (sid, gvp) in &self.guests_ram_only {
            let sim = gvp.cosine_similarity(&probe);
            if best_guest.map(|b| sim > b.2).unwrap_or(true) {
                best_guest = Some((sid, &gvp.label, sim));
            }
        }

        if owner_sim >= self.similarity_threshold
            && best_guest.map(|g| owner_sim >= g.2).unwrap_or(true)
        {
            return (SpeakerIdentity::Owner, owner_sim);
        }
        if let Some((sid, name, gsim)) = best_guest {
            if gsim >= self.similarity_threshold {
                return (
                    SpeakerIdentity::Guest {
                        name: name.to_string(),
                        session_id: *sid,
                    },
                    gsim,
                );
            }
        }
        (SpeakerIdentity::Unknown, owner_sim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn synth_voice(base_hz: f32, sr: u32) -> Vec<f32> {
        (0..sr)
            .map(|i| {
                let t = i as f32 / sr as f32;
                0.4 * (2.0 * PI * base_hz * t).sin()
                    + 0.25 * (2.0 * PI * base_hz * 2.0 * t).sin()
                    + 0.15 * (2.0 * PI * base_hz * 3.0 * t).sin()
            })
            .collect()
    }

    #[test]
    fn biometric_lock_accepts_owner_rejects_intruder_and_isolates_guest() {
        let mut lock = BiometricVoiceLock::new(0.75);
        let owner = synth_voice(125.0, 16000);
        let guest = synth_voice(265.0, 16000);
        let tv_noise = synth_voice(780.0, 16000);

        lock.enroll_owner(&owner, 16000, None).unwrap();
        let (id_own, sim_own) = lock.verify_speaker(&owner, 16000);
        assert!(id_own.is_owner(), "Owner rejected! sim={sim_own}");

        let (id_tv, sim_tv) = lock.verify_speaker(&tv_noise, 16000);
        assert_eq!(id_tv, SpeakerIdentity::Unknown, "TV noise accepted! sim={sim_tv}");

        lock.introduce_guest_ram_only("Anna", &guest, 16000).unwrap();
        let (id_g, _) = lock.verify_speaker(&guest, 16000);
        assert!(id_g.is_guest(), "Guest not identified");

        lock.end_guest_mode();
        let (id_after, _) = lock.verify_speaker(&guest, 16000);
        assert_eq!(id_after, SpeakerIdentity::Unknown, "Guest not wiped from RAM");
    }
}
