use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug)]
struct Bucket {
    rate_bytes_per_sec: u64,
    tokens: f64,
    last_refill: Instant,
}

/// Lightweight async token-bucket bandwidth limiter (`0` bytes/sec = unlimited).
#[derive(Debug, Clone)]
pub struct BandwidthLimiter {
    inner: Arc<Mutex<Bucket>>,
}

impl Default for BandwidthLimiter {
    fn default() -> Self {
        Self::unlimited()
    }
}

impl BandwidthLimiter {
    pub fn unlimited() -> Self {
        Self::new(0)
    }

    pub fn new(bytes_per_sec: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Bucket {
                rate_bytes_per_sec: bytes_per_sec,
                tokens: bytes_per_sec as f64,
                last_refill: Instant::now(),
            })),
        }
    }

    pub fn set_rate(&self, bytes_per_sec: u64) {
        if let Ok(mut b) = self.inner.lock() {
            b.rate_bytes_per_sec = bytes_per_sec;
            b.tokens = bytes_per_sec as f64;
            b.last_refill = Instant::now();
        }
    }

    pub fn rate_bytes_per_sec(&self) -> u64 {
        self.inner
            .lock()
            .map(|b| b.rate_bytes_per_sec)
            .unwrap_or(0)
    }

    pub async fn acquire(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let wait = {
            let Ok(mut b) = self.inner.lock() else {
                return;
            };
            if b.rate_bytes_per_sec == 0 {
                return;
            }
            let now = Instant::now();
            let elapsed = now.saturating_duration_since(b.last_refill).as_secs_f64();
            let rate = b.rate_bytes_per_sec as f64;
            b.tokens = (b.tokens + elapsed * rate).min(rate);
            b.last_refill = now;
            let needed = bytes as f64;
            if b.tokens >= needed {
                b.tokens -= needed;
                Duration::ZERO
            } else {
                let deficit = needed - b.tokens;
                b.tokens = 0.0;
                Duration::from_secs_f64((deficit / rate).min(5.0))
            }
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unlimited_returns_immediately_and_throttled_paces() {
        let fast = BandwidthLimiter::unlimited();
        let t0 = Instant::now();
        fast.acquire(10_000_000).await;
        assert!(t0.elapsed() < Duration::from_millis(20));

        // 100 KB/s: first 100 KB consumes initial burst, next 10 KB waits ~100ms.
        let throttled = BandwidthLimiter::new(100_000);
        throttled.acquire(100_000).await;
        let t1 = Instant::now();
        throttled.acquire(10_000).await;
        assert!(t1.elapsed() >= Duration::from_millis(60));
    }
}
