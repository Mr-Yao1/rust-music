//! Keep the most useful playback or download errors regardless of completion order.
use super::{Outcome, NAMES};
use std::cmp::Reverse;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Priority {
    Generic,
    Specific,
    Actionable,
}

struct Reason {
    priority: Priority,
    id: usize,
    text: String,
}

#[derive(Default)]
pub(super) struct Reasons {
    preview: Option<Reason>,
    problem: Option<Reason>,
    missed: bool,
}

impl Reasons {
    pub(super) fn record(&mut self, id: usize, out: Outcome, msg: &str) {
        let msg = msg.trim();
        if out == Outcome::Success || msg == "已切换歌曲" {
            return;
        }
        // A single resolver may report both a gateway error and a short
        // secondary recording. Keep its complete diagnostic together.
        let slot = if msg.contains("仅收到短片段") {
            &mut self.preview
        } else if out == Outcome::NoMatch {
            self.missed = true;
            return;
        } else {
            &mut self.problem
        };
        if msg.is_empty() {
            return;
        }
        let priority = if matches!(
            msg,
            "音源请求超时" | "播放请求超时，请稍后重试" | "目录请求失败" | "音源处理异常"
        ) {
            Priority::Generic
        } else if ["FLAC", "权限", "认证", "授权", "密钥", "401", "403", "429"]
            .iter()
            .any(|s| msg.contains(s))
        {
            Priority::Actionable
        } else {
            Priority::Specific
        };
        // Stable source IDs put the default gateway first in a tie.
        if slot
            .as_ref()
            .is_none_or(|old| (priority, Reverse(id)) > (old.priority, Reverse(old.id)))
        {
            let name = NAMES.get(id).copied().unwrap_or("音源");
            *slot = Some(Reason {
                priority,
                id,
                text: format!("{name} · {msg}"),
            });
        }
    }

    pub(super) fn finish(self, timed_out: bool) -> String {
        match (self.preview, self.problem) {
            (Some(preview), Some(problem)) if problem.priority != Priority::Generic => {
                format!("{} / {}", preview.text, problem.text)
            }
            (Some(preview), _) => preview.text,
            (_, Some(problem)) => problem.text,
            _ if timed_out => "音源请求超时".into(),
            _ if self.missed => "已尝试的音源均未找到匹配的录音".into(),
            _ => "暂无可用音源，请在设置中启用或测试音源".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Outcome::{Failed, Neutral, NoMatch, Success};

    #[test]
    fn preview_and_gateway_survive_late_misses_and_deadline() {
        for combined in [
            "仅收到短片段（11 秒） / 连接解析服务超时",
            "连接解析服务超时 / 仅收到短片段（11 秒）",
        ] {
            let mut reasons = Reasons::default();
            reasons.record(0, Failed, combined);
            reasons.record(1, NoMatch, "没有匹配的录音");
            reasons.record(2, Failed, "音源请求超时");
            reasons.record(3, Neutral, "已切换歌曲");
            assert_eq!(reasons.finish(true), format!("{} · {combined}", NAMES[0]));
        }
    }

    #[test]
    fn separate_preview_and_primary_error_are_order_independent() {
        let mut entries = [
            (0, Failed, "解析服务响应超时"),
            (1, Neutral, "仅收到短片段（11 秒）"),
            (3, Failed, "音频传输或校验失败"),
        ];
        for _ in 0..2 {
            let mut reasons = Reasons::default();
            for (id, outcome, message) in entries {
                reasons.record(id, outcome, message);
            }
            let result = reasons.finish(false);
            assert!(result.contains("仅收到短片段（11 秒）"));
            assert!(result.contains("解析服务响应超时"));
            assert!(!result.contains("音频传输或校验失败"));
            entries.reverse();
        }
    }

    #[test]
    fn specific_download_and_private_library_problems_remain_visible() {
        for (id, outcome, msg) in [
            (1, Neutral, "未提供 FLAC 原文件"),
            (0, Failed, "未提供 FLAC 原文件"),
            (4, Neutral, "个人曲库认证失败，请检查密钥与权限"),
            (5, Failed, "服务器连接失败，请检查地址和证书"),
            (6, Failed, "无法识别个人曲库响应"),
        ] {
            let mut reasons = Reasons::default();
            reasons.record(2, Failed, "目录请求失败");
            reasons.record(id, outcome, msg);
            reasons.record(0, NoMatch, "没有匹配的录音");
            assert_eq!(reasons.finish(true), format!("{} · {msg}", NAMES[id]));
        }
    }

    #[test]
    fn no_sources_no_recording_and_unfinished_search_are_distinct() {
        let mut reasons = Reasons::default();
        reasons.record(0, Success, "");
        reasons.record(1, Neutral, "已切换歌曲");
        assert!(reasons.finish(false).contains("暂无可用音源"));
        for timed_out in [false, true] {
            let mut reasons = Reasons::default();
            reasons.record(0, NoMatch, "没有匹配的录音");
            reasons.record(2, NoMatch, "没有匹配的录音");
            let result = reasons.finish(timed_out);
            assert_eq!(result.contains("匹配的录音"), !timed_out);
            assert_eq!(result.contains("超时"), timed_out);
        }
    }
}
