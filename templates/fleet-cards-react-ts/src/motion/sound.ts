// Sounds are made with the Web Audio API, so there are no sound files.
// Browsers allow sound only after a press, so earlier sounds are skipped.

type Sound =
  | 'draw'
  | 'land'
  | 'whoosh'
  | 'zap'
  | 'repair'
  | 'hit'
  | 'boom'
  | 'turn'
  | 'win'
  | 'lose';

const MUTED_KEY = 'fleet-cards-muted';
let muted = localStorage.getItem(MUTED_KEY) === 'true';
let context: AudioContext | undefined;
let out: AudioNode;
let hiss: AudioBuffer;
// When each sound last started, and how big it was. The same sound asked
// for twice at once plays once, unless the second is bigger.
const started = new Map<Sound, { at: number; power: number }>();

export const isMuted = () => muted;

export function setMuted(value: boolean) {
  muted = value;
  localStorage.setItem(MUTED_KEY, String(value));
}

function start() {
  if (context) {
    void context.resume();
    return;
  }
  context = new AudioContext();
  // Everything goes through a limiter, so sounds that land together
  // never clip.
  const limiter = context.createDynamicsCompressor();
  limiter.threshold.value = -6;
  limiter.knee.value = 0;
  limiter.ratio.value = 12;
  const volume = context.createGain();
  volume.gain.value = 0.8;
  volume.connect(limiter).connect(context.destination);
  out = volume;
  hiss = context.createBuffer(1, context.sampleRate, context.sampleRate);
  const samples = hiss.getChannelData(0);
  for (let i = 0; i < samples.length; i++) samples[i] = Math.random() * 2 - 1;
}
for (const press of ['pointerup', 'keydown']) {
  window.addEventListener(press, start);
}

// A note that slides from `from` to `to` hertz and dies away over `length`
// seconds, starting `at` seconds from now.
function tone(
  ctx: AudioContext,
  shape: OscillatorType,
  from: number,
  to: number,
  length: number,
  loudness: number,
  at = 0
) {
  const start = ctx.currentTime + at;
  const osc = ctx.createOscillator();
  osc.type = shape;
  osc.frequency.setValueAtTime(from, start);
  osc.frequency.exponentialRampToValueAtTime(to, start + length);
  const gain = ctx.createGain();
  gain.gain.setValueAtTime(loudness, start);
  gain.gain.exponentialRampToValueAtTime(0.001, start + length);
  osc.connect(gain).connect(out);
  osc.start(start);
  osc.stop(start + length);
}

// A burst of noise through a filter whose pitch slides from `from` to `to`:
// a rumble when low, a rush of air when high.
function noise(
  ctx: AudioContext,
  filter: BiquadFilterType,
  from: number,
  to: number,
  length: number,
  loudness: number,
  rise = 0
) {
  const start = ctx.currentTime;
  const source = ctx.createBufferSource();
  source.buffer = hiss;
  source.loop = true;
  const shape = ctx.createBiquadFilter();
  shape.type = filter;
  shape.frequency.setValueAtTime(from, start);
  shape.frequency.exponentialRampToValueAtTime(to, start + length);
  const gain = ctx.createGain();
  gain.gain.setValueAtTime(rise ? 0.001 : loudness, start);
  if (rise) gain.gain.exponentialRampToValueAtTime(loudness, start + rise);
  gain.gain.exponentialRampToValueAtTime(0.001, start + length);
  source.connect(shape).connect(gain).connect(out);
  source.start(start);
  source.stop(start + length);
}

// `power`, from 1 up, makes a hit or a boom bigger.
export function play(sound: Sound, power = 1) {
  const ctx = context;
  if (muted || !ctx || ctx.state !== 'running') return;
  const last = started.get(sound);
  if (last && ctx.currentTime - last.at < 0.05 && power <= last.power) return;
  started.set(sound, { at: ctx.currentTime, power });
  const p = Math.min(3, power);
  switch (sound) {
    case 'draw':
      tone(ctx, 'triangle', 700, 1400, 0.09, 0.4);
      break;
    case 'land':
      tone(ctx, 'sine', 160, 45, 0.25, 0.9);
      noise(ctx, 'lowpass', 900, 120, 0.2, 0.9);
      break;
    case 'whoosh':
      noise(ctx, 'bandpass', 300, 2200, 0.35, 1.6, 0.2);
      break;
    case 'zap':
      tone(ctx, 'square', 1900, 140, 0.28, 0.25);
      tone(ctx, 'sawtooth', 950, 90, 0.28, 0.2);
      break;
    case 'repair':
      [660, 880, 1320].forEach((pitch, step) =>
        tone(ctx, 'sine', pitch, pitch * 1.01, 0.22, 0.35, step * 0.07)
      );
      break;
    case 'hit':
      noise(ctx, 'lowpass', 2400, 200, 0.18 + 0.05 * p, 1 + 0.4 * p);
      tone(ctx, 'square', 240, 70, 0.12, 0.2 + 0.05 * p);
      break;
    case 'boom':
      noise(ctx, 'lowpass', 1400, 60, 0.6 + 0.3 * p, 1.4 + 0.5 * p);
      tone(ctx, 'sine', 110, 28, 0.5 + 0.2 * p, 0.6 + 0.2 * p);
      break;
    case 'turn':
      tone(ctx, 'square', 523, 523, 0.1, 0.2);
      tone(ctx, 'square', 784, 784, 0.18, 0.2, 0.09);
      break;
    case 'win':
      // C, E, G and a long high C.
      [523, 659, 784, 1047].forEach((pitch, step) =>
        tone(
          ctx,
          'square',
          pitch,
          pitch,
          step === 3 ? 0.7 : 0.14,
          0.22,
          step * 0.12
        )
      );
      break;
    case 'lose':
      // Falling, and slowing down.
      [392, 330, 262, 196].forEach((pitch, step) =>
        tone(
          ctx,
          'sawtooth',
          pitch,
          pitch * 0.97,
          step === 3 ? 0.9 : 0.24,
          0.22,
          step * 0.22
        )
      );
      break;
  }
}
