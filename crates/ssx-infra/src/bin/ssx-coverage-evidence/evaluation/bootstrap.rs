//! The frozen EXP077 statistical sampling sequence.

const SEED: u32 = 7_701;
const DRAWS: usize = 10_000;
const STATE: usize = 624;

struct Choices {
    state: [u32; STATE],
    next: usize,
}

impl Choices {
    fn frozen() -> Self {
        // CPython seeds MT19937 through the integer seed word array. The
        // frozen seed is one unsigned word, so the array index is always zero.
        let mut state = [0_u32; STATE];
        state[0] = 19_650_218;
        for index in 1..STATE {
            let previous = state[index - 1];
            state[index] = 1_812_433_253_u32
                .wrapping_mul(previous ^ (previous >> 30))
                .wrapping_add(index as u32);
        }
        let mut index = 1;
        for _ in 0..STATE {
            let previous = state[index - 1];
            state[index] = (state[index] ^ (previous ^ (previous >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(SEED);
            index += 1;
            if index == STATE {
                state[0] = state[STATE - 1];
                index = 1;
            }
        }
        for _ in 1..STATE {
            let previous = state[index - 1];
            state[index] = (state[index]
                ^ (previous ^ (previous >> 30)).wrapping_mul(1_566_083_941))
            .wrapping_sub(index as u32);
            index += 1;
            if index == STATE {
                state[0] = state[STATE - 1];
                index = 1;
            }
        }
        state[0] = 0x8000_0000;
        Self { state, next: STATE }
    }

    fn word(&mut self) -> u32 {
        if self.next == STATE {
            for index in 0..STATE {
                let joined = (self.state[index] & 0x8000_0000)
                    | (self.state[(index + 1) % STATE] & 0x7fff_ffff);
                let odd = if joined & 1 == 0 { 0 } else { 0x9908_b0df };
                self.state[index] = self.state[(index + 397) % STATE] ^ (joined >> 1) ^ odd;
            }
            self.next = 0;
        }
        let mut value = self.state[self.next];
        self.next += 1;
        value ^= value >> 11;
        value ^= (value << 7) & 0x9d2c_5680;
        value ^= (value << 15) & 0xefc6_0000;
        value ^ (value >> 18)
    }

    fn index(&mut self, length: usize) -> usize {
        let high = u64::from(self.word() >> 5);
        let low = u64::from(self.word() >> 6);
        let unit = ((high << 26) | low) as f64 * (1.0 / 9_007_199_254_740_992.0);
        (unit * length as f64) as usize
    }
}

/// nDCG deltas are binary64 values. Sum their exact dyadic numerators before
/// rounding; both approved cohort lengths divide by a power of two.
pub(super) fn ranking(values: &[f64]) -> super::Result<(f64, [f64; 2])> {
    require_count(values.len())?;
    let parts = values
        .iter()
        .map(|value| {
            if !value.is_finite() || value.abs() > 1.0 {
                return Err("ranking delta is outside its finite bounds".into());
            }
            if *value == 0.0 {
                return Ok((0_i128, -52));
            }
            let bits = value.to_bits();
            let exponent_bits = ((bits >> 52) & 0x7ff) as i32;
            if exponent_bits == 0 {
                return Err("ranking delta is below the exact bootstrap domain".into());
            }
            let exponent = exponent_bits - 1023 - 52;
            let mantissa = i128::from((bits & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000);
            Ok((
                if value.is_sign_negative() {
                    -mantissa
                } else {
                    mantissa
                },
                exponent,
            ))
        })
        .collect::<super::Result<Vec<_>>>()?;
    let scale = parts
        .iter()
        .filter(|(value, _)| *value != 0)
        .map(|(_, exponent)| *exponent)
        .min()
        .unwrap_or(-52);
    let integers = parts
        .iter()
        .map(|&(value, exponent)| {
            if value == 0 {
                Ok(0)
            } else if exponent - scale <= 65 {
                Ok(value << (exponent - scale))
            } else {
                Err("ranking delta exceeds the exact bootstrap accumulator".into())
            }
        })
        .collect::<super::Result<Vec<_>>>()?;
    let convert = |sum: i128| (sum as f64) * 2_f64.powi(scale - values.len().ilog2() as i32);
    let mut choices = Choices::frozen();
    let mut samples = (0..DRAWS)
        .map(|_| {
            (0..values.len())
                .map(|_| integers[choices.index(values.len())])
                .sum::<i128>()
        })
        .collect::<Vec<_>>();
    samples.sort_unstable();
    Ok((
        convert(integers.iter().sum()),
        [convert(samples[249]), convert(samples[9_749])],
    ))
}

pub(super) fn completions(deltas: &[i32]) -> super::Result<[i32; 2]> {
    require_count(deltas.len())?;
    let mut choices = Choices::frozen();
    let mut samples = (0..DRAWS)
        .map(|_| {
            (0..deltas.len())
                .map(|_| deltas[choices.index(deltas.len())])
                .sum::<i32>()
        })
        .collect::<Vec<_>>();
    samples.sort_unstable();
    Ok([samples[249], samples[9_749]])
}

fn require_count(count: usize) -> super::Result<()> {
    if !matches!(count, 4 | 8) {
        return Err("bootstrap requires the frozen four- or eight-task cohort".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp077_sampling_and_quantiles_match_the_original_choices_recipe() {
        let mut choices = Choices::frozen();
        assert_eq!(
            (0..12).map(|_| choices.index(8)).collect::<Vec<_>>(),
            [4, 0, 7, 0, 2, 0, 7, 0, 7, 4, 0, 7]
        );
        assert_eq!(
            ranking(&[-0.03, 0.0, 0.01, 0.02, 0.04, 0.01, -0.01, 0.03]).unwrap(),
            (0.00875, [-0.0062499999999999995, 0.0225])
        );
        assert!(ranking(&[0.0; 3]).is_err());
    }
}
