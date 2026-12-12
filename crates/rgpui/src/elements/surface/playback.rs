//! 播放节拍：按墙钟推进、不可见不出帧、一次只在途一帧、拖动进度条时合并 seek。
//!
//! 视频帧率和 UI 帧率不是一回事（24/30fps vs 60/120fps），所以节拍必须按**墙钟**
//! 算，而不是「每渲染一帧就取一帧」：
//! - 按渲染帧取帧会在高刷屏上把 30fps 的片子取成 120fps，解码器白白多解 4 倍；
//! - 窗口不可见 / 最小化时取帧，帧没有合成器来 release，几个槽位几秒就漏光；
//! - 拖动进度条会产生几十次 seek，必须只保留最后一次，否则解码器被拽着来回跳。
//!
//! 这里只做节拍判定，真正的解码线程由调用方持有（ffmpeg / VAAPI 句柄通常 `!Send`，
//! 钉死在一条专用线程里，通道上只过帧句柄）。

use std::time::{Duration, Instant};

/// 节拍的观测数据。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlaybackStats {
    /// 实际出帧数。
    pub frames: u64,
    /// 迟到帧数：`mark_presented` 时已经超过预定时刻的帧。
    pub late_frames: u64,
    /// 被合并掉的 seek 次数（只保留最后一次）。
    pub coalesced_seeks: u64,
}

/// 播放节拍器。
pub struct PlaybackClock {
    frame_interval: Duration,
    next_due: Option<Instant>,
    visible: bool,
    paused: bool,
    pending_seek: Option<Duration>,
    stats: PlaybackStats,
}

/// 默认帧间隔：30fps。拼错的 fps 不该把播放卡死。
pub const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_micros(33_333);

impl PlaybackClock {
    /// 按帧率构造；`fps <= 0` 或非有限值回退到 30fps。
    pub fn with_fps(fps: f32) -> Self {
        let interval = if fps.is_finite() && fps > 0.0 {
            Duration::from_secs_f32(1.0 / fps)
        } else {
            DEFAULT_FRAME_INTERVAL
        };
        Self::with_interval(interval)
    }

    /// 按帧间隔构造。
    pub fn with_interval(frame_interval: Duration) -> Self {
        Self {
            frame_interval,
            next_due: None,
            // 默认可见且未暂停：第一次调用 due 就能出帧，调用方不用额外 kick。
            visible: true,
            paused: false,
            pending_seek: None,
            stats: PlaybackStats::default(),
        }
    }

    /// 帧间隔。
    pub fn frame_interval(&self) -> Duration {
        self.frame_interval
    }

    /// 更新帧率（例如换片源）。下一帧按新间隔排。
    pub fn set_fps(&mut self, fps: f32) {
        let interval = if fps.is_finite() && fps > 0.0 {
            Duration::from_secs_f32(1.0 / fps)
        } else {
            DEFAULT_FRAME_INTERVAL
        };
        self.frame_interval = interval;
    }

    /// 窗口可见性。不可见时 `due` 恒为 `false`，避免取帧后没人 release。
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    /// 当前是否可见。
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 暂停。恢复时重新对齐当前时刻，不会补播暂停期间的帧。
    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        self.next_due = if paused { None } else { Some(now) };
    }

    /// 是否暂停。
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// 现在该不该出一帧。
    ///
    /// 返回 `true` 表示「可以取一帧交给渲染器」，调用方随后必须调 [`Self::mark_presented`]
    /// 或把帧还回帧池；返回 `false` 时继续显示上一帧。
    pub fn due(&self, now: Instant) -> bool {
        if !self.visible || self.paused {
            return false;
        }
        match self.next_due {
            None => true,
            Some(next) => now >= next,
        }
    }

    /// 记录「这一帧已经交出去了」，按墙钟排下一次。
    ///
    /// 不用 `now + interval` 累加而是以预定时刻为基准推进，避免每帧的调度误差累积成越来越大的漂移。
    pub fn mark_presented(&mut self, now: Instant) {
        let scheduled = self.next_due.unwrap_or(now);
        if now > scheduled + self.frame_interval {
            self.stats.late_frames += 1;
            self.next_due = Some(now + self.frame_interval);
        } else {
            // 落后不足一帧就照常排；已经落下一帧以上才重新对齐，避免连出好几帧追赶。
            let next = scheduled + self.frame_interval;
            self.next_due = Some(if next < now {
                now + self.frame_interval
            } else {
                next
            });
        }
        self.stats.frames += 1;
    }

    /// 请求跳转到某个播放位置。连续多次请求只保留最后一次。
    pub fn request_seek(&mut self, position: Duration) {
        if self.pending_seek.replace(position).is_some() {
            self.stats.coalesced_seeks += 1;
        }
    }

    /// 取走待处理的 seek（调用方拿到后交给解码线程，并重置节拍）。
    pub fn take_seek(&mut self) -> Option<Duration> {
        let seek = self.pending_seek.take()?;
        self.next_due = None;
        Some(seek)
    }

    /// 是否有待处理的 seek。
    pub fn has_pending_seek(&self) -> bool {
        self.pending_seek.is_some()
    }

    /// 观测数据。
    pub fn stats(&self) -> PlaybackStats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Instant {
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_millis(ms)
    }

    #[test]
    fn paces_by_wall_clock_not_render_frames() {
        let mut clock = PlaybackClock::with_fps(30.0);
        assert!(clock.due(at(0)), "首帧应立即出");
        clock.mark_presented(at(0));

        // 60fps 的渲染循环在 16ms 又来问：不该再出帧。
        assert!(!clock.due(at(16)));
        // 到 33ms 才该出下一帧。
        assert!(clock.due(at(34)));
        clock.mark_presented(at(34));
        assert_eq!(clock.stats().frames, 2);
    }

    #[test]
    fn hidden_window_never_produces_frames() {
        let mut clock = PlaybackClock::with_fps(60.0);
        clock.set_visible(false);
        assert!(!clock.due(at(0)));
        assert!(!clock.due(at(1000)));

        clock.set_visible(true);
        assert!(clock.due(at(1000)), "重新可见后应立刻恢复出帧");
    }

    #[test]
    fn pause_realigns_instead_of_catching_up() {
        let mut clock = PlaybackClock::with_fps(10.0);
        clock.mark_presented(at(0));
        clock.set_paused(true, at(10));
        assert!(!clock.due(at(500)));

        clock.set_paused(false, at(500));
        assert!(clock.due(at(500)));
        clock.mark_presented(at(500));
        // 恢复后按 500 重新排，不会把暂停期间的 49 帧一次性补上。
        assert_eq!(clock.stats().frames, 2);
        assert!(!clock.due(at(520)));
    }

    #[test]
    fn seeks_coalesce_to_last_request() {
        let mut clock = PlaybackClock::with_fps(30.0);
        clock.request_seek(Duration::from_secs(1));
        clock.request_seek(Duration::from_secs(2));
        clock.request_seek(Duration::from_secs(3));
        assert_eq!(clock.stats().coalesced_seeks, 2);
        assert_eq!(clock.take_seek(), Some(Duration::from_secs(3)));
        assert!(!clock.has_pending_seek());
        // seek 之后节拍重置，下一帧立即出。
        assert!(clock.due(at(0)));
    }

    #[test]
    fn late_frames_are_counted_and_realigned() {
        let mut clock = PlaybackClock::with_fps(30.0);
        clock.mark_presented(at(0));
        // 卡了 200ms 才交下一帧：算迟到并重新对齐，避免连续追赶。
        clock.mark_presented(at(200));
        assert_eq!(clock.stats().late_frames, 1);
        assert!(!clock.due(at(210)));
        assert!(clock.due(at(240)));
    }

    #[test]
    fn invalid_fps_falls_back_to_default() {
        assert_eq!(
            PlaybackClock::with_fps(0.0).frame_interval(),
            DEFAULT_FRAME_INTERVAL
        );
        assert_eq!(
            PlaybackClock::with_fps(-5.0).frame_interval(),
            DEFAULT_FRAME_INTERVAL
        );
        assert_eq!(
            PlaybackClock::with_fps(f32::NAN).frame_interval(),
            DEFAULT_FRAME_INTERVAL
        );
    }
}
