use std::f64::consts::TAU;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BandType {
    LowShelf,
    Peaking,
    HighShelf,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub frequency: f64,
    pub gain: f64,
    pub kind: BandType,
    pub q: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefficients {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

impl Coefficients {
    const UNITY: Self = Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };
}

fn clamped_frequency(sample_rate: f64, frequency: f64) -> f64 {
    let nyquist = sample_rate * 0.5;
    // Строго ниже Nyquist: sin(w0) не должен превращаться в ноль из-за clamp.
    let upper = nyquist * (1.0 - 1e-6);
    frequency.max(f64::MIN_POSITIVE).min(upper)
}

fn normalized(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Option<Coefficients> {
    let coefficients = Coefficients {
        b0: (b0 / a0) as f32,
        b1: (b1 / a0) as f32,
        b2: (b2 / a0) as f32,
        a1: (a1 / a0) as f32,
        a2: (a2 / a0) as f32,
    };
    // Для z² + a1·z + a2 строгая устойчивость: |a2| < 1 и |a1| < 1 + a2.
    // Проверяем f32-коэффициенты: округление на единичную окружность тоже запрещено.
    let stable = coefficients.a2.abs() < 1.0
        && coefficients.a1.abs() < 1.0 + coefficients.a2;
    ([coefficients.b0, coefficients.b1, coefficients.b2, coefficients.a1, coefficients.a2]
        .into_iter().all(f32::is_finite) && stable).then_some(coefficients)
}

impl Band {
    /// RBJ Audio EQ Cookbook, те же формулы, что у WebAudio BiquadFilterNode.
    /// Для shelf WebAudio фиксирует S=1, поэтому Q участвует только в peaking.
    /// Нечисловые и переполняющиеся коэффициенты не допускаются к PCM.
    pub fn coefficients(&self, sample_rate: u32) -> Option<Coefficients> {
        if self.gain == 0.0 { return Some(Coefficients::UNITY) }
        if sample_rate == 0 || !self.frequency.is_finite() || !self.gain.is_finite() ||
            (self.kind == BandType::Peaking && (!self.q.is_finite() || self.q <= 0.0))
        {
            return None;
        }
        let w0 = TAU * clamped_frequency(f64::from(sample_rate), self.frequency) / f64::from(sample_rate);
        let (sin, cos) = w0.sin_cos();
        let a = 10.0f64.powf(self.gain / 40.0);
        match self.kind {
            BandType::Peaking => {
                let alpha = sin / (2.0 * self.q);
                normalized(
                    1.0 + alpha * a,
                    -2.0 * cos,
                    1.0 - alpha * a,
                    1.0 + alpha / a,
                    -2.0 * cos,
                    1.0 - alpha / a,
                )
            }
            BandType::LowShelf => {
                let alpha = sin * std::f64::consts::FRAC_1_SQRT_2;
                let shelf = 2.0 * a.sqrt() * alpha;
                normalized(
                    a * ((a + 1.0) - (a - 1.0) * cos + shelf),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - shelf),
                    (a + 1.0) + (a - 1.0) * cos + shelf,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - shelf,
                )
            }
            BandType::HighShelf => {
                let alpha = sin * std::f64::consts::FRAC_1_SQRT_2;
                let shelf = 2.0 * a.sqrt() * alpha;
                normalized(
                    a * ((a + 1.0) + (a - 1.0) * cos + shelf),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - shelf),
                    (a + 1.0) - (a - 1.0) * cos + shelf,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - shelf,
                )
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct State {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

struct Filter {
    coefficients: Coefficients,
    states: Vec<State>,
}

impl Filter {
    fn process(&mut self, sample: f32, channel: usize) -> f32 {
        let c = self.coefficients;
        let state = &mut self.states[channel];
        let output = c.b0 * sample + c.b1 * state.x1 + c.b2 * state.x2
            - c.a1 * state.y1 - c.a2 * state.y2;
        state.x2 = state.x1;
        state.x1 = sample;
        state.y2 = state.y1;
        state.y1 = output;
        output
    }
}

pub(super) struct FilterChain {
    bands: Vec<Band>,
    filters: Vec<Option<Filter>>,
}

impl FilterChain {
    /// Выделяет состояние и вычисляет коэффициенты только на worker-потоке.
    pub(super) fn new(sample_rate: u32, channels: usize, bands: &[Band]) -> Option<Self> {
        assert!(channels > 0);
        if bands.iter().all(|band| band.gain == 0.0) {
            return Some(Self { bands: bands.to_vec(), filters: Vec::new() });
        }
        let mut filters = Vec::with_capacity(bands.len());
        for band in bands {
            if band.gain == 0.0 {
                filters.push(None);
            } else {
                filters.push(Some(Filter {
                    coefficients: band.coefficients(sample_rate)?,
                    states: vec![State::default(); channels],
                }));
            }
        }
        Some(Self { bands: bands.to_vec(), filters })
    }

    pub(super) fn matches(&self, bands: &[Band]) -> bool {
        self.bands == bands
    }

    /// Совпавшие по индексу и параметрам полосы сохраняют IIR-историю без копирования.
    pub(super) fn inherit_states(&mut self, previous: &mut Self) {
        if previous.filters.is_empty() { return; }
        for (index, new_slot) in self.filters.iter_mut().enumerate() {
            if previous.bands.get(index) != Some(&self.bands[index]) { continue }
            if let (Some(new), Some(old)) = (new_slot.as_mut(), previous.filters[index].as_mut()) {
                std::mem::swap(&mut new.states, &mut old.states);
            }
        }
    }

    pub(super) fn reset(&mut self) {
        for filter in self.filters.iter_mut().flatten() {
            filter.states.fill(State::default());
        }
    }

    pub(super) fn process_sample(&mut self, mut sample: f32, channel: usize) -> f32 {
        for filter in self.filters.iter_mut().flatten() {
            sample = filter.process(sample, channel);
        }
        sample
    }
}

pub(super) fn normalization_gain(enabled: bool, loudness: Option<f64>) -> f32 {
    match loudness {
        Some(value) if enabled && value.is_finite() && value != 0.0 => {
            10.0f64.powf(-value / 20.0).min(2.0) as f32
        }
        _ => 1.0,
    }
}

pub(super) struct GainRamp {
    started: Instant,
    from: f32,
    target: f32,
    sample_rate: f64,
}

impl GainRamp {
    pub(super) fn new(sample_rate: u32) -> Self {
        assert!(sample_rate > 0);
        Self { started: Instant::now(), from: 1.0, target: 1.0, sample_rate: f64::from(sample_rate) }
    }

    fn gain_at(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started).as_secs_f32();
        let progress = (elapsed * 2.0).min(1.0);
        self.from + (self.target - self.from) * progress
    }

    pub(super) fn prime(&mut self, target: f32) {
        self.from = target;
        self.target = target;
    }

    pub(super) fn boosting(&self, now: Instant) -> bool {
        self.target > 1.0 || self.gain_at(now) > 1.0
    }

    pub(super) fn limit_boost(&mut self, peak: f32, now: Instant) {
        // При резком переходе после тихого вступления учитываем пики еще до вывода буфера.
        const HEADROOM: f32 = 0.891_250_9;
        let ceiling = (HEADROOM / peak).max(1.0);
        let current = self.gain_at(now);
        if current > ceiling || self.target > ceiling {
            self.from = current.min(ceiling);
            self.target = self.target.min(ceiling);
            self.started = now;
        }
    }

    pub(super) fn set_target(&mut self, target: f32, now: Instant) {
        self.from = self.gain_at(now);
        self.target = target;
        self.started = now;
    }

    /// Время берётся один раз на callback; кадры интерполируются по той же шкале.
    pub(super) fn batch(&self, now: Instant) -> GainBatch {
        let elapsed = now.saturating_duration_since(self.started).as_secs_f64();
        let remaining = (0.5 - elapsed).max(0.0);
        GainBatch {
            initial: self.gain_at(now),
            target: self.target,
            step: ((self.target - self.from) as f64 / (0.5 * self.sample_rate)) as f32,
            target_frame: (remaining * self.sample_rate).ceil() as usize,
            frame: 0,
        }
    }
}

pub(super) struct GainBatch {
    initial: f32,
    target: f32,
    step: f32,
    target_frame: usize,
    frame: usize,
}

impl GainBatch {
    pub(super) fn next_frame(&mut self) -> f32 {
        let gain = if self.frame >= self.target_frame {
            self.target
        } else {
            self.initial + self.step * self.frame as f32
        };
        self.frame += 1;
        gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn process(chain: &mut FilterChain, pcm: &mut [f32], channels: usize) {
        for frame in pcm.chunks_exact_mut(channels) {
            for (channel, sample) in frame.iter_mut().enumerate() {
                *sample = chain.process_sample(*sample, channel);
            }
        }
    }

    fn response(coefficients: Coefficients, frequency: f64, sample_rate: u32) -> f64 {
        let w = TAU * frequency / f64::from(sample_rate);
        let (sin1, cos1) = w.sin_cos();
        let (sin2, cos2) = (2.0 * w).sin_cos();
        let c = coefficients;
        let nr = f64::from(c.b0) + f64::from(c.b1) * cos1 + f64::from(c.b2) * cos2;
        let ni = -f64::from(c.b1) * sin1 - f64::from(c.b2) * sin2;
        let dr = 1.0 + f64::from(c.a1) * cos1 + f64::from(c.a2) * cos2;
        let di = -f64::from(c.a1) * sin1 - f64::from(c.a2) * sin2;
        ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
    }

    fn tone_gain(band: Band, frequency: f64) -> f64 {
        let sample_rate = 48_000;
        let mut chain = FilterChain::new(sample_rate, 1, &[band]).unwrap();
        let mut input_power = 0.0;
        let mut output_power = 0.0;
        for index in 0..sample_rate as usize * 2 {
            let input = 0.25 * (TAU * frequency * index as f64 / f64::from(sample_rate)).sin();
            let output = f64::from(chain.process_sample(input as f32, 0));
            if index >= sample_rate as usize {
                input_power += input * input;
                output_power += output * output;
            }
        }
        (output_power / input_power).sqrt()
    }

    #[test]
    fn zero_gain_is_exact_unity_and_bypassed() {
        for kind in [BandType::LowShelf, BandType::Peaking, BandType::HighShelf] {
            let band = Band { frequency: 1000.0, gain: -0.0, kind, q: 1.0 };
            assert_eq!(band.coefficients(48_000), Some(Coefficients::UNITY));
            let input = [0.0, -0.0, 0.25, -0.75, f32::MIN_POSITIVE];
            let mut output = input;
            process(&mut FilterChain::new(48_000, 1, &[band]).unwrap(), &mut output, 1);
            assert_eq!(output, input);
        }
    }

    #[test]
    fn frequency_is_finite_and_strictly_below_nyquist() {
        let clamped = clamped_frequency(48_000.0, 30_000.0);
        assert!(clamped.is_finite() && clamped < 24_000.0);
        assert_eq!(clamped, clamped_frequency(48_000.0, 24_000.0));
        let band = Band { frequency: f64::MAX, gain: 6.0, kind: BandType::Peaking, q: 1.0 };
        let c = band.coefficients(48_000).unwrap();
        assert!([c.b0, c.b1, c.b2, c.a1, c.a2].into_iter().all(f32::is_finite));
    }

    #[test]
    fn peaking_processing_matches_coefficient_response() {
        let band = Band { frequency: 1000.0, gain: 6.0, kind: BandType::Peaking, q: 0.9 };
        let expected = response(band.coefficients(48_000).unwrap(), 1000.0, 48_000);
        assert!((expected - 10.0f64.powf(6.0 / 20.0)).abs() < 0.001);
        assert!((tone_gain(band, 1000.0) - expected).abs() < 0.002);
    }

    #[test]
    fn shelves_boost_and_cut_tone() {
        let low = Band { frequency: 1000.0, gain: 6.0, kind: BandType::LowShelf, q: 1.0 };
        let high = Band { frequency: 1000.0, gain: -6.0, kind: BandType::HighShelf, q: 1.0 };
        let low_expected = response(low.coefficients(48_000).unwrap(), 100.0, 48_000);
        let high_expected = response(high.coefficients(48_000).unwrap(), 10_000.0, 48_000);
        assert!((tone_gain(low, 100.0) - low_expected).abs() < 0.002);
        assert!((tone_gain(high, 10_000.0) - high_expected).abs() < 0.002);
        assert!((low_expected - 10.0f64.powf(6.0 / 20.0)).abs() < 0.01);
        assert!((high_expected - 10.0f64.powf(-6.0 / 20.0)).abs() < 0.01);
    }

    #[test]
    fn filter_state_does_not_leak_between_channels() {
        let band = Band { frequency: 1000.0, gain: 12.0, kind: BandType::Peaking, q: 1.0 };
        let mut chain = FilterChain::new(48_000, 2, &[band]).unwrap();
        let mut pcm = [0.0f32; 64];
        pcm[0] = 1.0;
        process(&mut chain, &mut pcm, 2);
        assert!(pcm.iter().step_by(2).any(|sample| *sample != 0.0));
        assert!(pcm.iter().skip(1).step_by(2).all(|sample| *sample == 0.0));
    }

    #[test]
    fn normalization_formula_and_half_second_ramp() {
        assert_eq!(normalization_gain(false, Some(6.0)), 1.0);
        assert_eq!(normalization_gain(true, None), 1.0);
        assert_eq!(normalization_gain(true, Some(0.0)), 1.0);
        assert!((normalization_gain(true, Some(6.0)) - 0.5011872).abs() < 1e-6);
        assert_eq!(normalization_gain(true, Some(-20.0)), 2.0);

        let start = Instant::now();
        let mut ramp = GainRamp::new(1000);
        ramp.set_target(0.5, start);
        let mut batch = ramp.batch(start);
        assert_eq!(batch.next_frame(), 1.0);
        for frame in 1..=500 {
            let gain = batch.next_frame();
            if frame == 250 { assert!((gain - 0.75).abs() < 1e-6) }
            if frame == 500 { assert_eq!(gain, 0.5) }
        }
        // Ни пауза, ни underrun не продлевают ramp: кадры между batch не нужны.
        assert_eq!(ramp.batch(start + Duration::from_millis(700)).next_frame(), 0.5);
        ramp.set_target(1.0, start + Duration::from_millis(700));
        assert_eq!(ramp.batch(start + Duration::from_millis(700)).next_frame(), 0.5);
        assert!((ramp.batch(start + Duration::from_millis(950)).next_frame() - 0.75).abs() < 1e-6);
        assert_eq!(ramp.batch(start + Duration::from_millis(1200)).next_frame(), 1.0);
    }

    #[test]
    fn invalid_coefficients_and_peaking_q_are_rejected() {
        let valid = Band { frequency: 1000.0, gain: 6.0, kind: BandType::Peaking, q: 1.0 };
        for q in [0.0, -1.0, f64::MIN_POSITIVE, f64::NAN, f64::INFINITY] {
            assert_eq!(Band { q, ..valid }.coefficients(48_000), None);
        }
        for band in [
            Band { frequency: f64::NAN, ..valid },
            Band { frequency: f64::INFINITY, ..valid },
            Band { gain: f64::NAN, ..valid },
            Band { gain: f64::INFINITY, ..valid },
            Band { gain: f64::MAX, ..valid },
            Band { gain: f64::MIN, ..valid },
        ] {
            assert_eq!(band.coefficients(48_000), None);
            assert!(FilterChain::new(48_000, 2, &[band]).is_none());
        }
        assert!(Band { kind: BandType::LowShelf, q: 0.0, ..valid }.coefficients(48_000).is_some());
        assert_eq!(Band { gain: 0.0, q: 0.0, ..valid }.coefficients(48_000), Some(Coefficients::UNITY));
    }

    #[test]
    fn unchanged_bands_keep_history_and_reset_clears_it() {
        let first = Band { frequency: 500.0, gain: 6.0, kind: BandType::Peaking, q: 1.0 };
        let second = Band { frequency: 4000.0, gain: -2.0, kind: BandType::HighShelf, q: 1.0 };
        let mut previous = FilterChain::new(48_000, 1, &[first, second]).unwrap();
        previous.process_sample(1.0, 0);
        let history = previous.filters[0].as_ref().unwrap().states[0].y1;
        assert_ne!(history, 0.0);

        let changed = Band { gain: -4.0, ..second };
        let mut next = FilterChain::new(48_000, 1, &[first, changed]).unwrap();
        assert!(next.matches(&[first, changed]));
        assert!(!next.matches(&[first, second]));
        next.inherit_states(&mut previous);
        assert_eq!(next.filters[0].as_ref().unwrap().states[0].y1, history);
        assert_eq!(next.filters[1].as_ref().unwrap().states[0].y1, 0.0);

        next.reset();
        for filter in next.filters.iter_mut().flatten() {
            assert!(filter.states.iter().all(|state| state.x1 == 0.0 && state.x2 == 0.0 &&
                state.y1 == 0.0 && state.y2 == 0.0));
        }
        assert_eq!(next.process_sample(0.0, 0), 0.0);
    }
}
