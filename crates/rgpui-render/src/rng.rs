//! 确定性伪随机数发生器：粒子模拟与游戏逻辑共用同一套可复现随机源。

/// xorshift64 确定性伪随机数发生器。
///
/// 相同种子产生完全相同的序列，可用于回放、存档与确定性测试；`0` 种子会替换为固定
/// 非零常量，避免退化成全零序列。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    /// 用种子初始化随机源。
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    /// 重置为初始种子，使后续序列从头复现。
    pub fn reseed(&mut self, seed: u64) {
        *self = Self::new(seed);
    }

    /// 产生下一个 64 位随机值。
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// 产生 `[0, 1)` 的 24 位精度浮点值。
    pub fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }

    /// 产生 `[min, max)` 内的均匀随机值；`max <= min` 时返回 `min`。
    pub fn range(&mut self, min: f32, max: f32) -> f32 {
        if max <= min {
            return min;
        }
        min + (max - min) * self.next_f32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_reproduces_sequence_and_reseed_restores_it() {
        let mut a = DeterministicRng::new(42);
        let mut b = DeterministicRng::new(42);
        let first: Vec<u64> = (0..8).map(|_| a.next_u64()).collect();
        let second: Vec<u64> = (0..8).map(|_| b.next_u64()).collect();
        assert_eq!(first, second);
        assert!(first.iter().all(|v| *v != 0));

        b.reseed(42);
        let replay: Vec<u64> = (0..8).map(|_| b.next_u64()).collect();
        assert_eq!(first, replay);
    }

    #[test]
    fn zero_seed_is_normalized_and_range_stays_in_bounds() {
        let mut zero = DeterministicRng::new(0);
        let mut fallback = DeterministicRng::new(0x9E37_79B9_7F4A_7C15);
        assert_eq!(zero.next_u64(), fallback.next_u64());

        let mut rng = DeterministicRng::new(7);
        for _ in 0..64 {
            let v = rng.next_f32();
            assert!((0.0..1.0).contains(&v));
            let r = rng.range(-2.0, 3.0);
            assert!((-2.0..3.0).contains(&r));
        }
        assert_eq!(rng.range(5.0, 1.0), 5.0);
    }
}
