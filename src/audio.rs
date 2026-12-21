//! Procedural fireworks audio: mortar thump, delayed break boom, crackle,
//! and a sustained mine hiss. Clips are synthesized as WAV in memory so the
//! native, web, and screensaver builds share the same sounds.

use bevy::audio::Volume;
use bevy::prelude::*;
use std::sync::Arc;

const SAMPLE_RATE: u32 = 22_050;
/// World units per second. Tuned so a typical apex booms about half a second
/// after the flash, the way a backyard shell does.
const SOUND_SPEED: f32 = 540.0;
const LISTENER: Vec2 = Vec2::new(0.0, -370.0);

/// One-shot request spawned by the sim; the audio systems turn it into playback.
#[derive(Component, Clone, Copy)]
pub enum SoundCue {
    Launch { x: f32 },
    Break { pos: Vec2, kind: BreakSound },
    Climb { duration: f32 },
    Mine,
}

#[derive(Clone, Copy)]
pub enum BreakSound {
    Aerial,
    Quiet,
    Crackle,
}

#[derive(Resource)]
pub struct SoundMuted(pub bool);

#[derive(Resource)]
pub struct AudioUnlock {
    pub ready: bool,
}

#[derive(Resource)]
pub(crate) struct SoundBank {
    launches: Vec<Handle<AudioSource>>,
    booms: Vec<Handle<AudioSource>>,
    quiet_booms: Vec<Handle<AudioSource>>,
    crackles: Vec<Handle<AudioSource>>,
    climbs: Vec<Handle<AudioSource>>,
    mine: Handle<AudioSource>,
    next: u32,
}

#[derive(Component)]
pub(crate) struct PendingSound {
    timer: Timer,
    clip: Handle<AudioSource>,
    volume: f32,
}

struct Noise(u32);

impl Noise {
    fn new(seed: u32) -> Self {
        Self(seed | 1)
    }

    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        self.0
    }

    fn signed(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / 8_388_608.0 - 1.0
    }

    fn unit(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / 16_777_215.0
    }
}

pub fn boom_delay_secs(burst: Vec2) -> f32 {
    let dist = burst.distance(LISTENER).max(80.0);
    (dist / SOUND_SPEED).clamp(0.18, 1.15)
}

fn distance_gain(pos: Vec2) -> f32 {
    let dist = pos.distance(LISTENER);
    (1.0 / (1.0 + dist / 720.0)).clamp(0.38, 1.0)
}

pub(crate) fn setup_audio(
    mut commands: Commands,
    mut sources: ResMut<Assets<AudioSource>>,
    muted: Res<SoundMuted>,
    mut global: ResMut<GlobalVolume>,
) {
    if muted.0 {
        global.volume = Volume::Linear(0.0);
    }

    let launches = (0..3)
        .map(|i| sources.add(clip(synth_launch(0xA11CE + i * 97))))
        .collect();
    let booms = (0..3)
        .map(|i| sources.add(clip(synth_boom(0xB00 + i * 131, false))))
        .collect();
    let quiet_booms = (0..2)
        .map(|i| sources.add(clip(synth_boom(0xF15 + i * 173, true))))
        .collect();
    let crackles = (0..3)
        .map(|i| sources.add(clip(synth_crackle(0xC4A + i * 191, 1.35))))
        .collect();
    let climbs = (0..2)
        .map(|i| sources.add(clip(synth_climb(0xC11B + i * 211, 3.4))))
        .collect();
    let mine = sources.add(clip(synth_mine(0xA11E)));

    commands.insert_resource(SoundBank {
        launches,
        booms,
        quiet_booms,
        crackles,
        climbs,
        mine,
        next: 1,
    });
}

pub(crate) fn unlock_audio(
    mut unlock: ResMut<AudioUnlock>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    touches: Res<Touches>,
) {
    if unlock.ready {
        return;
    }
    if keys.get_just_pressed().next().is_some()
        || mouse.get_just_pressed().next().is_some()
        || touches.any_just_pressed()
    {
        unlock.ready = true;
    }
}

pub(crate) fn toggle_mute(
    keys: Res<ButtonInput<KeyCode>>,
    mut muted: ResMut<SoundMuted>,
    mut global: ResMut<GlobalVolume>,
) {
    if keys.just_pressed(KeyCode::KeyM) {
        muted.0 = !muted.0;
        global.volume = Volume::Linear(if muted.0 { 0.0 } else { 1.0 });
        info!("sound: {}", if muted.0 { "muted" } else { "on" });
    }
}

pub(crate) fn play_cues(
    mut commands: Commands,
    mut bank: ResMut<SoundBank>,
    muted: Res<SoundMuted>,
    unlock: Res<AudioUnlock>,
    cues: Query<(Entity, &SoundCue)>,
) {
    let bank = &mut *bank;
    for (entity, cue) in &cues {
        commands.entity(entity).despawn();
        if muted.0 || !unlock.ready {
            continue;
        }
        match *cue {
            SoundCue::Launch { x } => {
                let clip = pick(&bank.launches, &mut bank.next);
                let gain = 0.55 * distance_gain(Vec2::new(x, LISTENER.y));
                play_now(&mut commands, clip, gain);
            }
            SoundCue::Break { pos, kind } => {
                let clip = match kind {
                    BreakSound::Aerial => pick(&bank.booms, &mut bank.next),
                    BreakSound::Quiet => pick(&bank.quiet_booms, &mut bank.next),
                    BreakSound::Crackle => pick(&bank.crackles, &mut bank.next),
                };
                let gain = match kind {
                    BreakSound::Aerial => 0.92,
                    BreakSound::Quiet => 0.48,
                    BreakSound::Crackle => 0.70,
                } * distance_gain(pos);
                commands.spawn(PendingSound {
                    timer: Timer::from_seconds(boom_delay_secs(pos), TimerMode::Once),
                    clip: clip.clone(),
                    volume: gain,
                });
                if matches!(kind, BreakSound::Crackle) {
                    let boom = pick(&bank.quiet_booms, &mut bank.next);
                    commands.spawn(PendingSound {
                        timer: Timer::from_seconds(boom_delay_secs(pos), TimerMode::Once),
                        clip: boom.clone(),
                        volume: 0.40 * distance_gain(pos),
                    });
                }
            }
            SoundCue::Climb { duration } => {
                let clip = pick(&bank.climbs, &mut bank.next);
                let speed = (3.4 / duration.max(0.8)).clamp(0.75, 1.45);
                commands.spawn((
                    AudioPlayer::new(clip.clone()),
                    PlaybackSettings::DESPAWN
                        .with_volume(Volume::Linear(0.28))
                        .with_speed(speed),
                ));
            }
            SoundCue::Mine => {
                play_now(&mut commands, bank.mine.clone(), 0.62);
            }
        }
    }
}

pub(crate) fn play_pending(
    mut commands: Commands,
    time: Res<Time>,
    muted: Res<SoundMuted>,
    mut pending: Query<(Entity, &mut PendingSound)>,
) {
    for (entity, mut sound) in &mut pending {
        sound.timer.tick(time.delta());
        if !sound.timer.is_finished() {
            continue;
        }
        if !muted.0 {
            play_now(&mut commands, sound.clip.clone(), sound.volume);
        }
        commands.entity(entity).despawn();
    }
}

fn play_now(commands: &mut Commands, clip: Handle<AudioSource>, volume: f32) {
    commands.spawn((
        AudioPlayer::new(clip),
        PlaybackSettings::DESPAWN.with_volume(Volume::Linear(volume.clamp(0.0, 1.0))),
    ));
}

fn pick(clips: &[Handle<AudioSource>], next: &mut u32) -> Handle<AudioSource> {
    *next = next.wrapping_mul(1664525).wrapping_add(1013904223);
    clips[(*next as usize) % clips.len()].clone()
}

fn clip(samples: Vec<f32>) -> AudioSource {
    AudioSource {
        bytes: Arc::from(encode_wav(&normalize(&samples), SAMPLE_RATE)),
    }
}

fn normalize(samples: &[f32]) -> Vec<f32> {
    let peak = samples
        .iter()
        .fold(0.0_f32, |m, s| m.max(s.abs()))
        .max(1e-4);
    let gain = 0.86 / peak;
    samples
        .iter()
        .map(|s| (s * gain).clamp(-1.0, 1.0))
        .collect()
}

fn encode_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        let v = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
        pcm.extend_from_slice(&v.to_le_bytes());
    }
    let data_len = pcm.len() as u32;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&pcm);
    out
}

fn synth_launch(seed: u32) -> Vec<f32> {
    let n = (SAMPLE_RATE as f32 * 0.62) as usize;
    let mut noise = Noise::new(seed);
    let mut lp = 0.0;
    let mut out = vec![0.0; n];
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let env = (t / 0.018).min(1.0) * (-t * 4.6).exp();
        let cutoff = 0.08 + 0.42 * (t / 0.62);
        lp += cutoff * (noise.signed() - lp);
        let thump = (TAU * (78.0 - 30.0 * t) * t).sin() * (-t * 18.0).exp();
        *sample = lp * env * 0.85 + thump * 0.55;
    }
    out
}

fn synth_boom(seed: u32, quiet: bool) -> Vec<f32> {
    let dur = if quiet { 0.72 } else { 1.15 };
    let n = (SAMPLE_RATE as f32 * dur) as usize;
    let mut noise = Noise::new(seed);
    let mut lp = 0.0;
    let mut out = vec![0.0; n];
    let body = if quiet { 0.55 } else { 1.0 };
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let freq = 92.0 - 48.0 * (t / dur).min(1.0);
        let boom = (TAU * freq * t).sin() * (-t * if quiet { 6.5 } else { 3.8 }).exp();
        lp += 0.12 * (noise.signed() - lp);
        let crack_env = if t < 0.07 {
            (1.0 - t / 0.07) * (-t * 8.0).exp()
        } else {
            0.0
        };
        let crack = noise.signed() * crack_env;
        let rumble = lp * (-t * 2.4).exp();
        *sample = (boom * 0.95 + crack * 0.70 + rumble * 0.45) * body;
    }
    out
}

fn synth_crackle(seed: u32, dur: f32) -> Vec<f32> {
    let n = (SAMPLE_RATE as f32 * dur) as usize;
    let mut noise = Noise::new(seed);
    let mut out = vec![0.0; n];
    let mut hp = 0.0;
    let mut prev = 0.0;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let gate = if noise.unit() < 0.012 + 0.02 * (1.0 - t / dur) {
            0.7 + 0.3 * noise.unit()
        } else {
            0.0
        };
        let raw = noise.signed() * gate;
        hp = 0.72 * (hp + raw - prev);
        prev = raw;
        let env = (1.0 - t / dur).powf(0.65);
        out[i] = hp * env;
        // Occasional sharper pop.
        if gate > 0.85 {
            out[i] += noise.signed() * 0.55 * env;
        }
    }
    out
}

fn synth_climb(seed: u32, dur: f32) -> Vec<f32> {
    let n = (SAMPLE_RATE as f32 * dur) as usize;
    let mut noise = Noise::new(seed);
    let mut lp = 0.0;
    let mut out = vec![0.0; n];
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let u = (t / dur).clamp(0.0, 1.0);
        let env = smooth_gate(u) * (0.45 + 0.55 * u);
        lp += (0.10 + 0.25 * u) * (noise.signed() - lp);
        let whistle = (TAU * (420.0 + 180.0 * u) * t).sin() * 0.08;
        *sample = (lp * 0.9 + whistle) * env;
    }
    out
}

fn synth_mine(seed: u32) -> Vec<f32> {
    let dur = 5.05;
    let n = (SAMPLE_RATE as f32 * dur) as usize;
    let mut noise = Noise::new(seed);
    let mut lp = 0.0;
    let mut hp = 0.0;
    let mut prev = 0.0;
    let mut out = vec![0.0; n];
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let fade_in = (t / 0.18).min(1.0);
        let fade_out = ((dur - t) / 0.28).clamp(0.0, 1.0);
        lp += 0.18 * (noise.signed() - lp);
        let crack_gate = if noise.unit() < 0.018 { 1.0 } else { 0.0 };
        let raw = noise.signed() * crack_gate;
        hp = 0.68 * (hp + raw - prev);
        prev = raw;
        out[i] = (lp * 0.55 + hp * 0.70) * fade_in * fade_out;
    }
    out
}

fn smooth_gate(u: f32) -> f32 {
    let fade_in = (u / 0.08).min(1.0);
    let fade_out = ((1.0 - u) / 0.12).clamp(0.0, 1.0);
    fade_in * fade_out
}

const TAU: f32 = std::f32::consts::TAU;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_is_pcm_mono() {
        let bytes = encode_wav(&[0.0, 0.5, -0.5], SAMPLE_RATE);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(bytes.len(), 44 + 6);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            SAMPLE_RATE
        );
    }

    #[test]
    fn higher_bursts_boom_later() {
        let low = boom_delay_secs(Vec2::new(0.0, -200.0));
        let high = boom_delay_secs(Vec2::new(0.0, 420.0));
        assert!(high > low);
        assert!(low >= 0.18 && high <= 1.15);
    }

    #[test]
    fn synth_clips_are_nonzero() {
        for clip in [
            synth_launch(1),
            synth_boom(2, false),
            synth_crackle(3, 0.4),
            synth_mine(4),
        ] {
            assert!(clip.iter().any(|s| s.abs() > 0.01));
        }
    }
}
