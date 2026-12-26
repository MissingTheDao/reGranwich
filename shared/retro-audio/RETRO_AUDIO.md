# retro-audio

An engine-neutral software audio core in Rust for ports of early-2000s games. It is the audio
companion of the renderer core `retro-wgpu`.

- **What:** a standalone cargo crate, about 4,800 lines of library code plus tests and examples.
- **Toolchain:** Rust 1.99.1, pinned by `rust-toolchain.toml`. Edition 2024.
- **Licence:** MIT OR Apache-2.0 (the same as retro-wgpu), see
  `LICENSE-MIT` / `LICENSE-APACHE`. All dependencies are permissive (see "Licences").
- **No game data or game code** is in the crate. Every test uses synthetic signals.

## Status per stage

| Stage | Content | Status |
|---|---|---|
| 1 | Core: lock-free RT mixer, resampler, voices (static/stream), PCM formats, volume/pan laws, priorities + stealing, buses, cpal/SDL3/null/offline backends, tone example | done, tested |
| 2 | Decoders: IMA-ADPCM (raw, MS blocks) + variant hook, Xbox ADPCM, GameCube DSP-ADPCM, PS2 VAG/PS-ADPCM, PCM, streaming decode | done, tested |
| 3 | 3D: DS3D listener/sources, distance models, cones, doppler, head-relative/disabled, HRTF-free panning | done, tested |
| 4 | EAX 2.0-parameter FDN reverb, per-voice sends, room rolloff, air absorption, EAX2 property arithmetic | done, tested |
| 4b | Second reverb parameter path: the open EFX reverb / I3DL2 parameter set (decay, HF reference and ratio up to 2, HF limit, levels, delays) | done, tested; LF controls, echo, modulation not rendered yet |
| – | Adaptation for a DirectSound-style front end (linear-in-dB distance curve, out-of-range EAX size, DS ring-streaming test; faithful reverb-off mode, DS cursors) | done |
| – | API front ends (DirectSound-style, OpenAL-style) | separate crates, not part of the core |

All tests pass with `cargo test`; they are all offline. The `tone` example plays
on the default device, so it was built but not run here.

## Crate layout

| file | content |
|---|---|
| `src/engine.rs` | `Engine` (control thread): voice allocation, priorities and stealing, stream refills, parameter API, `render_offline` |
| `src/mixer.rs` | `Mixer` (audio thread): command processing, voices, ramps, filters, sends, buses, reverb, output |
| `src/spsc.rs` | Bounded lock-free SPSC queue (commands and events) |
| `src/buffer.rs` | `SoundBuffer` (atomic f32 storage, writable while playing), `StreamRing`, `StreamSource` |
| `src/resample.rs` | 32-tap Kaiser windowed-sinc polyphase resampler with 9 bandwidth tables |
| `src/format.rs` | PCM formats (s8/u8/s16le/s16be/f32le/f32be), dB / millibel helpers, `Volume` |
| `src/pan.rs` | Pan laws: constant power, linear, −4.5 dB compromise, DirectSound, balance |
| `src/filter.rs` | One-pole low-pass specified by its gain at 5 kHz (the EAX HF reference) |
| `src/spatial.rs` | `Listener`, `Source3D`, distance models, cones, doppler, `spatialize` |
| `src/reverb.rs` | `ReverbParams` (EAX2 units), `EfxReverbParams` + `MillibelListener` (open EFX / I3DL2 set), `Reverb` (FDN), air absorption |
| `src/eax.rs` | `Eax2Listener` / `Eax2Buffer` → crate parameters, environment-size scaling |
| `src/codec/` | `BlockDecoder`, `BlockStream`, `ima`, `xbox`, `dsp`, `vag`, `pcm` (+ reference encoders) |
| `src/backend/` | `AudioOutput` trait; `CpalOutput`, `Sdl3Output` (feature `sdl3`), `NullOutput`, `OfflineOutput` |
| `tests/` | `stage1_mixer`, `stage2_codecs`, `stage3_3d`, `stage4_reverb`, `stage4_efx_reverb`, `ds_ring`, `rt_no_alloc`, `common/` (analysis) |
| `examples/tone.rs` | Synthetic tone with a pitch and pan sweep on the default device |

Features: `cpal` (default) and `sdl3` (links the system SDL3 through `sdl3-sys`). With
`--no-default-features` the crate has no dependencies at all; only the null and offline
backends are left.

## API overview

```rust
use std::sync::Arc;
use retro_audio::{*, backend::{AudioOutput, CpalOutput}};

let mut out = CpalOutput::open_default()?;                 // or Sdl3Output / NullOutput
let (mut engine, mixer) = Engine::new(EngineConfig {
    sample_rate: out.format().sample_rate,                 // render at the device rate
    max_voices: 128, pan_law: PanLaw::DirectSound, pan_law_3d: PanLaw::ConstantPower,
    ..Default::default()
});
out.start(mixer)?;                                         // mixer moves to the device thread

let pcm: &[u8] = /* s16le mono 24 kHz */;
let buf = Arc::new(SoundBuffer::from_pcm(pcm, SampleFormat::S16Le, Channels::Mono, 24000));
let v = engine.play(&buf, VoiceParams { volume: Volume::millibels(-600).as_linear(), looping: true, priority: 5, ..Default::default() })?;
engine.set_3d(v, Some(Source3D { position: [3.0, 0.0, 1.0], mute_at_max_distance: true, ..Default::default() }))?;
engine.set_listener(Listener { rolloff_factor: 0.0, ..Default::default() })?;
engine.set_environment(eax::Eax2Listener { decay_time: 3.1, ..Default::default() }.to_reverb_params())?;
engine.set_send(v, 1.0, 1.0)?;

// streaming: any FnMut(&mut [f32]) -> usize, or a decoder
let stream = codec::BlockStream::new(file, codec::dsp::DspDecoder::from_header(&hdr));
engine.play_stream(stream, Channels::Mono, 32000, 16384, VoiceParams::default())?;

loop { engine.update(); /* once per game frame: events + stream refills */ }
```

- **Voice control:** `stop`, `set_paused`, `seek`, `set_volume`, `set_pan`, `set_pitch`,
  `set_frequency` (DS `SetFrequency`), `set_bus`, `set_looping`, `set_direct_hf`, `set_send`,
  `set_quality`, `set_params`, `set_priority`, `set_3d`.
- **Queries:** `is_playing`, `position` (play cursor in source frames), `cursors` (play and
  write cursor, DirectSound style), `active_voices`,
  `stream_ring` (fill level, underruns).
- **Global settings:** `set_bus_params` (gain, parent, mute), `set_master_volume`,
  `set_pan_law(_3d)`, `set_listener`, `set_environment`, `set_reverb_bus`,
  `set_reverb_enabled` ("faithful" mode = off).
- **Offline rendering:** for tests and tools, call `mixer.render(&mut buf, channels)` directly,
  or use `render_offline(&mut engine, &mut mixer, frames, block)`. Both are deterministic: the
  same commands always give bit-identical output.

## Design

**Threads and real-time safety.**
- `Engine::new` allocates everything up front: voices, bus buffers, scratch, the resampler
  tables, reverb delay lines (about 2 MB at 48 kHz), and both queues.
- The control thread sends `Command`s over an SPSC queue. The audio thread sends `Event`s back
  (voice ended) over a second one.
- Buffers and stream rings are `Arc`s that travel in the commands and come back in the
  `Ended` event. Their last reference is therefore always dropped on the control thread.
- The render path takes no locks and makes no syscalls. `tests/rt_no_alloc.rs` installs a
  counting global allocator and checks that the render path allocates and frees nothing. The
  load in that test covers voice churn, stealing, streams, 3D, sends, reverb parameter changes
  and environment-size changes.
- If the event queue is full, the event is leaked and counted rather than freed. With the
  engine's sizing this cannot happen.

**Mixing.**
- The mixer renders in blocks of 128 frames. Per-voice gains (left, right and send) and bus
  gains ramp linearly over one block, so there are no clicks.
- Voices mix into their bus. Sub-buses mix into their parent bus (the parent must have a lower
  id), and bus 0 is the master.
- The reverb send is mono and global. The reverb output goes into the reverb bus (master by
  default).
- Output is clamped to ±1. Mono devices get (L+R)/2; on devices with more than 2 channels,
  stereo goes to the first two.

**Resampling.**
- Each voice keeps a 32-frame history and interpolates a Kaiser-windowed sinc (β = 7.5), with
  256 tabulated phases linearly interpolated.
- When the step is above 1 (pitch up, or a higher source rate), the cutoff drops to the output
  Nyquist. It uses one of 9 precomputed bandwidth tables, so pitch changes don't alias. The
  `pitch_up_does_not_alias` test checks this.
- Equal rates at an integer position are passed through bit-exact.
- Measured 1 kHz THD+N:
  - 8 kHz source: −101 dB
  - 11.025 kHz and 22.05 kHz: −86 to −88 dB
  - 32 kHz: −78 dB
  - 44.1 kHz: −87 dB
  - 48 kHz: −155 dB
- `Quality::Linear` is available for cheap voices.

**Voices.**
- A voice plays either a static `SoundBuffer` (with optional loop region) or a stream ring.
- Its parameters are volume (linear; `Volume` converts dB and millibels), pan, pitch, frequency
  override, bus, loop, priority, interpolation quality, direct HF, send and send HF, plus an
  optional `Source3D`.
- Stereo sources are panned as balance (DirectSound law for the DS pan law). In 3D they are
  downmixed to mono.
- Voices are handles with a slot and a serial number, so stale handles are rejected.
- **Stealing** happens when every slot is busy. The victim is the lowest-priority voice, then
  the quietest (last applied gain), then the oldest. A new voice steals only if its priority is
  at least the victim's; otherwise the call returns `NoFreeVoice`. Stealing can be turned off.

**Streams.**
- `play_stream` fills a ring of N frames before the voice starts. `Engine::update` tops it up
  from the `StreamSource` on the control thread.
- An underrun plays silence and is counted; it does not end the stream. End of stream comes
  from the source returning 0, and the voice ends once the ring is empty.
- Static buffers can also be rewritten while they play, which is what DirectSound streaming
  needs. Samples are relaxed atomics, `write_pcm` takes any PCM format, and `position()` is the
  play cursor. `tests/ds_ring.rs` refills a looping 100 ms buffer behind the cursor and checks
  that the output stays continuous.
- The voice reads about 17 source frames ahead of the reported play cursor (the resampler's
  look-ahead). A writer must stay at least that far behind the cursor.

**3D (DirectSound3D model).**
- Coordinates are left-handed: +x right, +y up, +z forward.
- `spatialize` computes, per block:
  - the distance gain,
  - the cone gain,
  - a pan of sin(azimuth) in the listener frame, through `pan_law_3d` (constant power by
    default; there is no HRTF),
  - the doppler pitch factor,
  - the distance for air absorption and room rolloff.
- **Distance models:**
  - `InverseClamped` (DS3D/OpenAL): `min/(min+rolloff·(d−min))`. This is the default.
  - `PowerClamped`: `(min/d)^rolloff`.
  - `LinearClamped`.
  - `LinearDbClamped(range)`: linear in dB down to `-range` at max distance (a software curve
    some engines use).
  - `None`.
- **Max distance:** attenuation is clamped at max distance, or muted beyond it with
  `mute_at_max_distance` (DSBCAPS_MUTE3DATMAXDISTANCE).
- **Cones:** 0 dB inside the inner half-angle and the outside volume beyond the outer
  half-angle, interpolated linearly in dB between them.
- **Doppler:** `f' = f·(c − DF·v_l)/(c − DF·v_s)`. The velocities are projected on the
  source→listener axis, c = 343.3 m/s ÷ distance factor, and DF is the doppler factor.
- **Modes:** `HeadRelative` interprets position, velocity and cone orientation in listener
  space, with zero listener velocity. `Disabled` plays centred at unity, as DS3DMODE_DISABLE
  does.
- The tests check gains, pans, cones and doppler against these formulas on rendered audio.

**Reverb (EAX 2.0 parameters, own FDN).**
- **Signal flow:**
  1. The send passes through the Room gain and the RoomHF low-pass, then into a pre-delay line.
  2. 7 early-reflection taps start at ReflectionsDelay. Their pattern is scaled by
     EnvironmentSize, and each channel's energy equals the Reflections level.
  3. A late tap at ReflectionsDelay + ReverbDelay (minus the shortest FDN line) feeds 4
     allpass diffusers. Their coefficient is 0.7 × Diffusion.
  4. The diffusers feed an 8-line FDN with Hadamard feedback, scaled by the Reverb level.
- **Decay:** each line gets gain `10^(−3·L/(T60·fs))`, so the measured RT60 matches DecayTime:
  0.5, 1.0, 2.5 and 6.0 s measure as 0.505, 0.996, 2.500 and 6.002 s.
- **HF decay:** each line has a one-pole low-pass that sets the 5 kHz decay to
  DecayTime × DecayHFRatio. A ratio of 0.3 measures 0.60 s HF against 1.97 s LF.
- **DecayHFRatio > 1** is clamped to 1, since a one-pole low-pass cannot boost HF.
- **DECAYHFLIMIT** caps the HF decay at 60 dB ÷ (air absorption × 343.3 m/s).
- **Size and density:** EnvironmentSize scales the delay lengths (7.5 m nominal). Density, an
  extension that is not part of EAX2, scales the FDN lengths; 1 gives EAX2 behaviour.
- **Per-voice send:**
  - send level × volume × room-rolloff distance gain, where the rolloff factor is the source's
    plus the listener's, relative to the source's min distance;
  - the send HF filter.
- **Air absorption:** `10^(AirAbsorptionHF·d·factor/2000)` at 5 kHz on the direct path of 3D
  voices.
- When Room is −10000 and the input is silent, the reverb stops processing once its tail has
  died.

**Reverb, second parameter path (open EFX reverb / I3DL2 parameter set).**
`Reverb::set_efx_params(&EfxReverbParams)` or `Engine::set_environment_efx`; `set_params` switches
back to the path above, whose output is unchanged (bit-identical).
- Same FDN, with a fixed nominal line scale (density scales the lines, as above). The late onset
  is exactly ReflectionsDelay + LateReverbDelay for every density.
- **HF decay:** a second-order high shelf per line, its dB midpoint at the HF reference. Its gain
  there gives DecayTime × DecayHFRatio; the ratio may be 0.1..2 (above 1 the shelf boosts). The
  line gain is corrected so the decay time is exact at the LF reference.
- **HF limit:** caps the HF decay at 60 dB ÷ (air absorption in dB/m × 343.3 m/s), the
  published rule.
- **Air absorption:** on the direct path of 3D voices, a second-order high shelf at the HF
  reference: loss `10^(AirAbsorptionGainHF-in-mB·d·factor/2000)` at the reference, its square
  above it, low and mid frequencies untouched (the shape of the open implementation, measured
  in octaves from the reference). The first path keeps its one-pole filter at 5 kHz.
- **Levels:** the parameter set defines relative levels only. Late energy is normalised against
  the decay time. Two constants (early reflections −2.1 dB, late −0.35 dB) set the absolute
  level to the mean energy of a widely used open implementation of the set, measured as a black
  box (rendered impulse responses; no source consulted) over four rooms from small to very large.
  Level steps between rooms follow the parameters.
- **Known differences from that implementation (measured):**
  - It loses more HF than the published definition in long tails, even with the HF limit off:
    at a 20 s decay, 12 kHz decays in 3.6 s and 6 kHz in 8.7 s (5 s decay: 2.1 s and 3.5 s).
    Not modelled here. With a very large room (20 s, HF limit on), this makes our HF decay at
    twice the HF reference 24 % longer than theirs. If long tails sound too bright, this is the
    first thing to revisit.
  - Our late reverb reaches its level over about 50 ms (diffusers, FDN fill); theirs starts at
    full level.
- Not rendered yet: LF controls (gain_lf, decay_lf_ratio, lf_reference), echo, modulation. They
  are stored and returned by `Reverb::efx_params`.

**Codecs.**
- All codecs share one trait, `BlockDecoder` (fixed-size block → interleaved i16).
  `decode_all` decodes a whole buffer; `BlockStream<R: Read>` turns any decoder into a
  `StreamSource`.
- **IMA:**
  - Uses the IMA/DVI step and index tables, a raw nibble stream, and Microsoft IMA blocks.
  - **The variant hook** is `trait ImaVariant { decode_nibble, low_nibble_first }`. The
    reference encoder is generic over it: it tries all 16 codes through the variant's own
    decode. Any variant therefore gets a matching encoder for tests for free.
- **Xbox ADPCM:** IMA blocks of 36 bytes per channel, giving 64 samples per block. The header
  sample is not emitted; `with_header_sample` emits it, for 65 samples per block. Check this
  against real data.
- **DSP-ADPCM:**
  - 8-byte frames of 14 samples, with 8 coefficient pairs.
  - The standard big-endian 0x60-byte header can be both read and written, along with
    nibble↔sample address helpers.
  - Interleaved multichannel data is supported.
- **PS-ADPCM:**
  - 16-byte frames of 28 samples, with 5 filters.
  - Flags: end, repeat and loop start (exposed as `loop_start_frame`). A flags-7 frame is an
    end marker.
  - The `VAGp` header can be both read and written, and interleaved data is supported.
- **Quality:** every decoder matches its reference encoder's reconstruction bit for bit. SNRs
  on the test signal:

  | Codec | SNR |
  |---|---|
  | IMA, raw stream | 30.6 dB |
  | IMA, MS blocks | 34.4 dB |
  | Xbox ADPCM | 29.6 dB |
  | DSP-ADPCM | 48.8 dB |
  | PS-ADPCM | 39.6 dB |

- A DSP stream played through `BlockStream` renders exactly like the decoded static buffer.

**Backends.**
- `AudioOutput { name, format, start(Mixer), stop }`:
  - **cpal:** WASAPI on Windows. On Linux it uses ALSA, which reaches PulseAudio and PipeWire
    through their ALSA plugins. CoreAudio on macOS. It runs at the device's default
    rate/format (f32, i16, u16, i32 or u8), with a preallocated scratch buffer.
  - **SDL3:** an `SDL_OpenAudioDeviceStream` with an f32 stereo callback at the device rate.
    `SDL_InitSubSystem(AUDIO)` is reference-counted with the host's SDL use.
  - **Null:** a real-time thread that renders and discards the audio.
  - **Offline:** renders on demand.

## Provenance

Everything in this crate was written fresh from public knowledge:
- textbook DSP (windowed sinc, Kaiser window, one-pole filters, Schroeder allpass, Hadamard
  FDN, Schroeder decay integration);
- public format descriptions (the IMA/DVI ADPCM recommendation's tables, the Microsoft IMA WAV
  block layout, the Nintendo DSP-ADPCM frame and header layout, the Sony PS-ADPCM frame layout
  and VAG header);
- the public DirectSound3D and EAX 2.0 property semantics and default values.

No third-party decoder, mixer or reverb source code was consulted or copied, and no game code or
data (samples, presets or tables) is included. Game-specific mapping notes live with the games
project, not here.

**Dependencies:**

| crate | licence | use |
|---|---|---|
| cpal 0.18.2 | Apache-2.0 | default output backend (feature `cpal`) |
| alsa 0.11 / alsa-sys 0.4 | Apache-2.0 OR MIT / MIT | cpal on Linux |
| libc, cfg-if, bitflags, dasp_sample | MIT OR Apache-2.0 | cpal |
| sdl3-sys 0.7.3 (+ pkg-config, vcpkg) | Zlib (MIT OR Apache-2.0) | SDL3 backend (feature `sdl3`), links system SDL3 (Zlib) |
| Windows: windows / windows-sys / windows-core… | MIT OR Apache-2.0 | cpal WASAPI |
| macOS: coreaudio-rs, objc2, block2… | MIT / MIT OR Apache-2.0 | cpal CoreAudio |

`cargo metadata` over all targets lists 91 packages. They are all MIT, Apache-2.0, Zlib, BSD,
or dual-licensed with one of those (some are "Unlicense OR MIT"). The one exception is
`unicode-ident` ((MIT OR Apache-2.0) AND Unicode-3.0, also permissive). It is pulled in only
through cpal's Android (`jni`) and wasm proc-macro dependencies, so it is not in Windows or
Linux builds.

## Latency and resampler look-ahead

- **Mixer delay (offline, deterministic):** an impulse played between two renders appears in the
  first output frame of the next render at block sizes 256, 512 and 1024, both at the device rate
  and through the sinc resampler (a 22.05 kHz source at 48 kHz). `examples/latency_probe.rs
  --offline` measures it.
- **Why the sinc resampler adds no delay:** when a voice starts (and on a seek) its resampler
  history is primed with the next `HALF + 1` source frames from the start position, so the
  kernel's group delay is taken from look-ahead in the source, not from output time.
- **Seek:** restarts the voice's resampler and filters at the new position (no added latency,
  but no crossfade either: like DirectSound `SetCurrentPosition`, a jump can click).
- **Stream underrun:** the voice keeps running and reads silence while its ring is empty (counted
  as underrun frames); the stream resumes later by the length of the gap. There is no extra
  latency and no extra click from the resampler (the gap edges pass the same low-pass), but the
  gap itself is audible.
- **Device latency:** depends on the backend; the SDL3 backend renders in chunks of the device
  period SDL grants and reports it (`device_frames()`). `ProbeLog` records per-callback timing
  for measurements.
- **Device rate (SDL3):** `Sdl3Output::open_default_at(rate)` renders at the caller's rate and
  opens the physical device at that rate, so SDL does not convert when the device accepts it; use
  it when the sound server's rate is known. `Sdl3Output::open_default()` renders at the rate SDL
  reports for an opened default device; with some backends that is SDL's own default rather than
  the sound server's rate (seen: 44100 reported while the server ran at 48000), and the server
  then resamples (an extra stage and some latency). `device_info()` reports the device format SDL
  sees (rate, channels, period, and the answer before opening). The logical device opened to read
  the format stays open until `start` has opened the stream, so the physical device is not closed
  and reopened in between (some USB devices click on that). Tests run the open/report/start/stop
  path on SDL's dummy driver; the formats a real device reports are only checked on hardware.

## Tests

`cargo test` runs every test offline, on synthetic signals.

| suite | checks |
|---|---|
| unit (19) | SPSC order/capacity/threaded/drop, formats and dB/mB, pan-law centre levels and DS pan, filter gain at 5 kHz, resampler identity and half-sample accuracy, DSP nibble addresses + known frame, DS3D formulas, cones, EAX listener/buffer arithmetic and size scaling |
| `stage1_mixer` (16) | 1 kHz through the resampler from 6 rates (frequency ±0.2 Hz, amplitude ±0.003, THD+N < −70 dB), 9 kHz upsampled, pitch/frequency override, no alias on pitch-up, pan laws with −6 dB volume, voice end and position, loops and loop regions, s8/s16le/s16be/f32 agree, stereo balance, streaming with refill callback, underrun counting, priorities and stealing, buses and mute, gain ramps, pause/seek and determinism, offline and null backends |
| `stage2_codecs` (8) | IMA tables and known values, IMA raw / MS stereo / variant-hook round trips, Xbox ADPCM, DSP (header round trip, mono, stereo interleave), VAG (header, end flags, known frame), streaming decode equal to the static decode |
| `stage3_3d` (6) | rendered distance gain vs `min/(min+rolloff(d−min))` for 3 rolloffs × 5 distances, max-distance clamp and mute, pan for front/right/30°/turned/moved listener, head-relative and disabled, cone inside/outside/transition, doppler (source, listener, factor 2, distance factor, off), 3D stereo downmix and toggling 3D |
| `stage4_efx_reverb` (7) | second path: mid decay ±5 % at 1/4/8 s, HF ratio 0.4 and 1.6 at the HF reference, HF limit (and no effect without air absorption), early/late onsets ±1 ms, level steps for late/early/room gain, late energy independent of the decay time, millibel conversion |
| `stage4_efx_air` (4) | second-path air absorption: loss at the reference (−18 dB at 100 m, −1.8 dB at 10 m), shelf shape (6k/3k and 12k/3k ratios, 250 Hz and 750 Hz), no air = transparent, first path unchanged |
| `stage4_reverb` (8) | RT60 vs DecayTime (±10 %), HF/LF decay ratio, DECAYHFLIMIT, reflection delay/energy/size scaling, late onset, Room level, engine sends (level², room rolloff 1/16, distance-independent without rolloff), air absorption −5 dB at 100 m, EAX occlusion through the engine (LF −5 dB, 5 kHz −20 dB), faithful mode (reverb off: no tail) |
| `ds_ring` (1) | DS-style looping ring refilled behind the play cursor: continuous output (THD+N < −60 dB), cursor progress, write cursor = play + look-ahead |
| `rt_no_alloc` (1) | no allocation or free on the render path under heavy churn |
| doctest (1) | backend usage compiles |

The build was also checked with `--features sdl3` and with the `tone` example. Clippy is not
installed for the pinned toolchain, so it was not run.

## Follow-ups and open points

- **API front ends** (DirectSound-style, OpenAL-style, …) live in separate crates on top of this
  one; none is part of the core.
- **Custom IMA variants:** the `ImaVariant` hook is ready; no variant beyond the standard ones is
  implemented here.
- **Xbox ADPCM header sample:** confirm whether the header sample is emitted, i.e. 64 or 65
  samples per block.
- **PS-ADPCM rounding:** confirm the exact rounding against hardware captures if bit-exactness
  matters.
- **EAX environment-size scaling:** the level scaling in `Eax2Listener::set_environment_size`
  is a model.
- **EAX buffer AUTO flags and OutsideVolumeHF** are not modelled.
- **Performance and latency:** not measured yet (planned: release-build cost per voice with sinc
  versus linear, reverb on/off; output latency per backend). Consider SIMD for the 32-tap inner
  loop if needed.
- **Microsoft's NO_VIRTUALIZATION pan law** is unspecified. A constant-power azimuth pan is
  used; compare by ear.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. Copyright (c) 2026 The retro-audio contributors.
