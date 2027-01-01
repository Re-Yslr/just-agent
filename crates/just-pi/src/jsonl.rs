//! 严格 JSONL 分帧：只按 LF（0x0A）切记录。
//!
//! pi 1.12.0 的 RPC 协议要求从 stdout 的字节流里按 LF 切分记录，并去掉可选的
//! 前置 CR（CRLF 输入）。U+2028 / U+2029 是 JSON 字符串里的合法字符，绝不能
//! 当作记录边界；Node.js readline 会这样切，所以这里完全不使用行读取器，而
//! 是对原始字节做扫描（UTF-8 的续字节不会等于 0x0A，按字节扫描是安全的）。

/// 单条记录超过上限时的说明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineTooLong {
    /// 配置的最大单行字节数。
    pub limit: usize,
}

/// JsonlDecoder::push 的输出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedLine {
    /// 一条完整记录（不含结尾 LF，已去掉可选的结尾 CR）。
    Line(Vec<u8>),
    /// 某条记录超过上限，已被丢弃（一直丢弃到下一个 LF 为止）。
    TooLong(LineTooLong),
}

/// 增量 JSONL 解码器。可以按任意字节边界喂数据（分片、粘连都可以）。
#[derive(Debug, Clone)]
pub struct JsonlDecoder {
    buf: Vec<u8>,
    limit: usize,
    skipping: bool,
}

impl JsonlDecoder {
    /// 创建一个解码器。limit 是单条记录（不含 LF）的最大字节数；0 表示不限制。
    pub fn new(limit: usize) -> Self {
        Self { buf: Vec::new(), limit, skipping: false }
    }

    /// 当前缓冲中尚未完成的字节数。
    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    /// 是否正在丢弃一条超长记录（直到下一个 LF）。
    pub fn is_skipping(&self) -> bool {
        self.skipping
    }

    /// 喂入一段原始字节，返回本次能确定的完整记录。
    ///
    /// 记录只在字节 0x0A（LF）处切分；若该字节前紧邻一个 0x0D（CR），会去掉
    /// 这个 CR。其他任何 Unicode 行分隔符都不会触发切分。
    pub fn push(&mut self, chunk: &[u8]) -> Vec<DecodedLine> {
        let mut out = Vec::new();
        let mut rest = chunk;
        while !rest.is_empty() {
            if self.skipping {
                match rest.iter().position(|&b| b == b'\n') {
                    Some(pos) => {
                        self.skipping = false;
                        rest = &rest[pos + 1..];
                        continue;
                    }
                    None => break,
                }
            }
            match rest.iter().position(|&b| b == b'\n') {
                Some(pos) => {
                    self.buf.extend_from_slice(&rest[..pos]);
                    if self.limit > 0 && self.buf.len() > self.limit {
                        self.buf.clear();
                        out.push(DecodedLine::TooLong(LineTooLong { limit: self.limit }));
                    } else {
                        let mut line = std::mem::take(&mut self.buf);
                        if line.last() == Some(&b'\r') {
                            line.pop();
                        }
                        out.push(DecodedLine::Line(line));
                    }
                    rest = &rest[pos + 1..];
                }
                None => {
                    self.buf.extend_from_slice(rest);
                    if self.limit > 0 && self.buf.len() > self.limit {
                        self.buf.clear();
                        self.skipping = true;
                        out.push(DecodedLine::TooLong(LineTooLong { limit: self.limit }));
                    }
                    break;
                }
            }
        }
        out
    }

    /// 输入流结束：把残留的最后一段（没有以 LF 结尾）也交出来。
    ///
    /// 严格 JSONL 要求每条记录以 LF 结尾，但实际崩溃退出时可能有半个记录；
    /// 调用方会把它交给 JSON 解析，失败就作为 MalformedRecord 事件暴露。
    pub fn finish(&mut self) -> Vec<DecodedLine> {
        let mut out = Vec::new();
        if self.skipping {
            self.skipping = false;
            self.buf.clear();
            return out;
        }
        if !self.buf.is_empty() {
            let mut line = std::mem::take(&mut self.buf);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            out.push(DecodedLine::Line(line));
        }
        out
    }
}

/// 把任意可序列化值编码成一条 JSONL 记录（含结尾 LF）。
///
/// serde_json 的紧凑序列化会把字符串内的换行转义成反斜杠 n，因此记录内部不会
/// 出现裸 LF；U+2028 / U+2029 保持原样，正是“只在 LF 处切”的由来。
pub fn encode_json_line<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: &str) -> DecodedLine {
        DecodedLine::Line(s.as_bytes().to_vec())
    }

    #[test]
    fn splits_only_on_lf_and_keeps_unicode_separators() {
        let mut decoder = JsonlDecoder::new(0);
        let text = "{\"type\":\"message_update\",\"delta\":\"a\u{2028}b\u{2029}c\"}\nnext\n";
        let got = decoder.push(text.as_bytes());
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], line("{\"type\":\"message_update\",\"delta\":\"a\u{2028}b\u{2029}c\"}"));
        assert_eq!(got[1], line("next"));
    }

    #[test]
    fn handles_glued_and_fragmented_input_at_every_boundary() {
        let full = "{\"a\":1}\n{\"b\":\"汉字\"}\r\n{\"c\":null}\n";
        let bytes = full.as_bytes();
        for step in [1usize, 2, 3, 5, 7, 11] {
            let mut decoder = JsonlDecoder::new(0);
            let mut got = Vec::new();
            for part in bytes.chunks(step) {
                for item in decoder.push(part) {
                    got.push(item);
                }
            }
            for item in decoder.finish() {
                got.push(item);
            }
            assert_eq!(got.len(), 3, "step={step}");
            assert_eq!(got[0], line("{\"a\":1}"));
            assert_eq!(got[1], line("{\"b\":\"汉字\"}"));
            assert_eq!(got[2], line("{\"c\":null}"));
        }
    }

    #[test]
    fn strips_only_one_optional_cr() {
        let mut decoder = JsonlDecoder::new(0);
        let got = decoder.push(b"a\r\r\n");
        assert_eq!(got, vec![line("a\r")]);
    }

    #[test]
    fn reports_too_long_and_recovers_at_next_lf() {
        let mut decoder = JsonlDecoder::new(4);
        let got = decoder.push(b"123456789\nok\n");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], DecodedLine::TooLong(LineTooLong { limit: 4 }));
        assert_eq!(got[1], line("ok"));
        assert!(!decoder.is_skipping());
    }

    #[test]
    fn finish_returns_unterminated_tail() {
        let mut decoder = JsonlDecoder::new(0);
        assert!(decoder.push(b"partial").is_empty());
        assert_eq!(decoder.finish(), vec![line("partial")]);
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn encode_appends_one_lf_and_keeps_u2028() {
        let bytes = encode_json_line(&serde_json::json!({"delta": "x y"})).unwrap();
        assert_eq!(bytes.last(), Some(&b'\n'));
        assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        assert!(std::str::from_utf8(&bytes).unwrap().contains(' '));
    }
}
