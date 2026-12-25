//! 最小 WebM(Matraška/EBML) 解析：只为解出「VP9 色彩帧 + BlockAdditional alpha 帧」
//! 这一种结构（素材由 ffmpeg -c:v libvpx-vp9 编码，alpha 在 BlockAddID=1 的
//! BlockAdditional 里，与 ffmpeg 官方 VP9-alpha muxing 约定一致）。
//!
//! 为什么不用 matroska crate/crates.io 上的解析器：它们普遍不把 BlockAdditional
//! 暴露成「每帧一条」，或者引入整个 tokio/字节数组抽象——我们要的就是一个
//! `Vec<u8>` 上的游标。解析失败一律返回 Err，上层（video::open_decoder）回落
//! ffmpeg 管道，绝不带病硬解。
//!
//! 支持范围（故意只支持这些，其余回落）：
//!   - EBML 头、Segment、Info、Tracks（找 V_VP9 视频轨的 TrackNumber）
//!   - Cluster 内 SimpleBlock 与 BlockGroup→Block（含 Xiph/Fixed/EBML lacing，
//!     每个 frame 单独产出）
//!   - BlockGroup→BlockAdditions→BlockMore(BlockAddID=1)→BlockAdditional（alpha，
//!     归属同组的最后一个色彩帧）

use std::path::Path;

/// 一个待解码帧：色彩 VP9 载荷 + 可选 alpha VP9 载荷。
pub struct Chunk<'a> {
    pub color: &'a [u8],
    pub alpha: Option<&'a [u8]>,
}

/// 已整读入内存的 webm 片段（单段素材 ≤1.8MB，不流式读盘）。
pub struct WebmClip {
    data: Vec<u8>,
    /// 色彩轨的 TrackNumber（Block 头里的 VINT 与它比对）
    color_track: u64,
    /// 第一个 Cluster 的元素起始偏移（rewind 回这里）
    first_cluster_at: usize,
    /// 当前解析游标（元素体内部）
    cursor: usize,
}

impl WebmClip {
    /// 读文件并解析轨道头。没有 V_VP9 视频轨 / 没有 Cluster / 结构不认识 → Err。
    pub fn open(path: &Path) -> Result<Self, String> {
        let data = std::fs::read(path).map_err(|e| format!("读 webm：{e}"))?;
        let mut p = Parser { data: &data, pos: 0 };
        let mut color_track = None;
        let mut first_cluster_at = None;

        // 顶层：EBML 头 + Segment；对不认识的一律跳过子树
        while let Some((id, start, end)) = p.next_element()? {
            match id {
                ID_SEGMENT => {
                    // Segment 体里找 Tracks 与第一个 Cluster（递归一层，未知元素跳子树）
                    let mut q = Parser { data: &data, pos: start };
                    while q.pos < end {
                        let Some((id2, s2, e2)) = q.next_element()? else { break };
                        if id2 == ID_TRACKS {
                            color_track = find_vp9_track(&data, s2, e2)?;
                        } else if id2 == ID_CLUSTER {
                            first_cluster_at = Some(s2);
                            break; // 后面的 Cluster 由 read_chunk 顺序走
                        }
                        q.pos = e2;
                    }
                }
                _ => p.pos = end,
            }
        }
        let color_track = color_track.ok_or("webm 里没有 V_VP9 视频轨")?;
        let first_cluster_at = first_cluster_at.ok_or("webm 里没有 Cluster")?;
        Ok(Self {
            data,
            color_track,
            first_cluster_at,
            cursor: first_cluster_at,
        })
    }

    /// 下一帧。`Ok(None)` = 到 EOF（rewind 重来）。
    pub fn read_chunk(&mut self) -> Result<Option<Chunk<'_>>, String> {
        let mut p = Parser { data: &self.data, pos: self.cursor };
        while let Some((id, start, end)) = p.next_element()? {
            p.pos = end;
            if id == ID_SIMPLE_BLOCK {
                self.cursor = p.pos;
                let frames = parse_block_frames(&self.data, start, end, self.color_track)?;
                let color = &self.data[frames[0].0..frames[0].1];
                return Ok(Some(Chunk { color, alpha: None }));
            }
            if id == ID_BLOCK_GROUP {
                // Block + BlockAdditions：先记 Block 的第一个帧，再扫组内 alpha
                let mut block_range: Option<(usize, usize)> = None;
                let mut alpha_range: Option<(usize, usize)> = None;
                let mut q = Parser { data: &self.data, pos: start };
                while q.pos < end {
                    let Some((id2, s2, e2)) = q.next_element()? else { break };
                    q.pos = e2;
                    match id2 {
                        ID_BLOCK => block_range = Some((s2, e2)),
                        ID_BLOCK_ADDITIONS => {
                            alpha_range = find_block_additional(&self.data, s2, e2)?;
                        }
                        _ => {}
                    }
                }
                let Some((bs, be)) = block_range else {
                    return Err("BlockGroup 里没有 Block".into());
                };
                let frames = parse_block_frames(&self.data, bs, be, self.color_track)?;
                if frames.len() != 1 {
                    return Err("带 alpha 的 Block 不该 lacing".into());
                }
                let color = &self.data[frames[0].0..frames[0].1];
                let alpha = alpha_range.map(|(s, e)| &self.data[s..e]);
                self.cursor = p.pos;
                return Ok(Some(Chunk { color, alpha }));
            }
            if id == ID_CLUSTER {
                // **透明层**：后续 Cluster 不能整块跳过（end 会吞掉体内所有块）——
                // 把游标拨回体内，下一轮 next_element 从它的子元素继续
                p.pos = start;
                continue;
            }
            // 其他（Timecode / Void 等）：继续走
        }
        Ok(None)
    }

    /// 回卷：一次播放结束（looping）后回到第一个 Cluster。
    pub fn rewind(&mut self) {
        self.cursor = self.first_cluster_at;
    }
}

// ---------- 元素 ID（EBML，含 marker 位） ----------

const ID_SEGMENT: u64 = 0x1853_8067;
const ID_TRACKS: u64 = 0x1654_AE6B;
const ID_CLUSTER: u64 = 0x1F43_B675;
const ID_SIMPLE_BLOCK: u64 = 0xA3;
const ID_BLOCK_GROUP: u64 = 0xA0;
const ID_BLOCK: u64 = 0xA1;
const ID_BLOCK_ADDITIONS: u64 = 0x75A1;
/// Matroska 规范的 BlockMore=0xE6 / BlockAdditional=0xED，但 **ffmpeg muxer 写
/// 0xA6 / 0xA5**（ffmpeg-9.1 libavformat/matroska.h:240,243——它的私有历史约定，
/// 自家 demuxer 也只认自己的）。素材全是 ffmpeg 编的，规范/ffmpeg 两套都收。
const ID_BLOCK_MORE_FFMPEG: u64 = 0xA6;
const ID_BLOCK_MORE_SPEC: u64 = 0xE6;
const ID_BLOCK_ADD_ID: u64 = 0xEE;
const ID_BLOCK_ADDITIONAL_FFMPEG: u64 = 0xA5;
const ID_BLOCK_ADDITIONAL_SPEC: u64 = 0xED;

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    /// 读下一个元素：返回 (id, 体起始, 体结束)。到头返回 None。
    fn next_element(&mut self) -> Result<Option<(u64, usize, usize)>, String> {
        if self.pos >= self.data.len() {
            return Ok(None);
        }
        let (id, n) = read_ebml_id(self.data, self.pos).ok_or("EBML id 截断")?;
        self.pos += n;
        let (size, n2) = read_ebml_size(self.data, self.pos).ok_or("EBML size 截断")?;
        self.pos += n2;
        let start = self.pos;
        let end = start
            .checked_add(usize::try_from(size).map_err(|_| "EBML size 溢出")?)
            .ok_or("EBML size 溢出")?;
        if end > self.data.len() {
            return Err("EBML 元素越界（截断的 webm？）".into());
        }
        Ok(Some((id, start, end)))
    }
}

/// EBML **元素 ID**：首字节连同长度标记位一起保留（0x1F43B675 的 0x1F 是 ID 的一部分）。
fn read_ebml_id(data: &[u8], pos: usize) -> Option<(u64, usize)> {
    let first = *data.get(pos)?;
    if first == 0 {
        return None;
    }
    let width = first.leading_zeros() as usize + 1; // 1..=8
    if pos + width > data.len() || width > 8 {
        return None;
    }
    let mut v = first as u64;
    for b in &data[pos + 1..pos + width] {
        v = (v << 8) | *b as u64;
    }
    Some((v, width))
}

/// EBML **VINT size**：去掉首字节的长度标记位。
fn read_ebml_size(data: &[u8], pos: usize) -> Option<(u64, usize)> {
    let first = *data.get(pos)?;
    if first == 0 {
        return None;
    }
    let width = first.leading_zeros() as usize + 1;
    if pos + width > data.len() || width > 8 {
        return None;
    }
    let mut v = (first & (0xFFu16 >> width) as u8) as u64;
    for b in &data[pos + 1..pos + width] {
        v = (v << 8) | *b as u64;
    }
    Some((v, width))
}

/// 在 Tracks 子树里找 CodecID == "V_VP9" 的视频轨号。
fn find_vp9_track(data: &[u8], start: usize, end: usize) -> Result<Option<u64>, String> {
    let mut q = Parser { data, pos: start };
    while q.pos < end {
        let Some((id, s, e)) = q.next_element()? else { break };
        q.pos = e;
        if id != 0xAE {
            continue; // TrackEntry
        }
        let mut r = Parser { data, pos: s };
        let mut number = None;
        let mut is_video = false;
        let mut is_vp9 = false;
        while r.pos < e {
            let Some((fid, fs, fe)) = r.next_element()? else { break };
            r.pos = fe;
            match fid {
                0xD7 => number = Some(vint_value(data, fs, fe)?), // TrackNumber
                0x83 => is_video = vint_value(data, fs, fe)? == 1, // TrackType == video
                0x86 => is_vp9 = &data[fs..fe] == b"V_VP9",        // CodecID
                _ => {}
            }
        }
        if is_video && is_vp9 {
            return Ok(number);
        }
    }
    Ok(None)
}

/// 定长整数元素（TrackNumber/TrackType 等）。
fn vint_value(data: &[u8], start: usize, end: usize) -> Result<u64, String> {
    let mut v = 0u64;
    for &b in &data[start..end] {
        v = (v << 8) | b as u64;
    }
    Ok(v)
}

/// SimpleBlock / Block：track VINT + timecode i16 + flags + lacing → 各帧 (起,止)。
fn parse_block_frames(
    data: &[u8],
    start: usize,
    end: usize,
    color_track: u64,
) -> Result<Vec<(usize, usize)>, String> {
    let mut p = start;
    let (track, n) = read_ebml_size(data, p).ok_or("Block track VINT 截断")?;
    p += n;
    if track != color_track {
        return Err("Block 不在色彩轨上（多轨 webm 不支持，回落 ffmpeg）".into());
    }
    p += 2; // timecode i16
    let flags = *data.get(p).ok_or("Block flags 截断")?;
    p += 1;
    let lacing = (flags >> 1) & 0b11;
    if lacing == 0 {
        return Ok(vec![(p, end)]);
    }
    // lacing：帧数 = 第一个字节 + 1
    let count = (*data.get(p).ok_or("lacing 截断")? as usize) + 1;
    p += 1;
    let mut sizes = Vec::with_capacity(count);
    match lacing {
        0b10 => {
            // Xiph：每帧长度 = 逐字节 255 累加
            for _ in 0..count - 1 {
                let mut s = 0usize;
                loop {
                    let b = *data.get(p).ok_or("Xiph lacing 截断")?;
                    p += 1;
                    s += b as usize;
                    if b != 255 {
                        break;
                    }
                }
                sizes.push(s);
            }
        }
        0b01 => {
            // Fixed：均分
            let rest = end - p;
            if !rest.is_multiple_of(count) {
                return Err("Fixed lacing 除不尽".into());
            }
            sizes.extend(std::iter::repeat_n(rest / count, count - 1));
        }
        0b11 => {
            // EBML lacing：首帧 VINT，后续有符号差分 VINT
            let (first, n) = read_ebml_size(data, p).ok_or("EBML lacing 截断")?;
            p += n;
            sizes.push(first as usize);
            for _ in 0..count - 2 {
                let (d, n) = read_ebml_size(data, p).ok_or("EBML lacing 截断")?;
                p += n;
                // 有符号：VINT 去掉长度位后按字节宽重解释为 zigzag-ish（matroska 规范：
                // 读取为「值 - (2^(7*w-1) - 1)」的有符号差）
                let width = n; // 已消费的字节数
                let bias = (1u64 << (7 * width - 1)) - 1;
                let diff = d as i64 - bias as i64;
                let prev = *sizes.last().ok_or("EBML lacing 空表")?;
                sizes.push((prev as i64 + diff) as usize);
            }
        }
        _ => unreachable!(),
    }
    // 末帧吃剩余
    let mut out = Vec::with_capacity(count);
    let mut s = p;
    for sz in &sizes {
        let e = s + sz;
        if e > end {
            return Err("lacing 帧越界".into());
        }
        out.push((s, e));
        s = e;
    }
    out.push((s, end));
    Ok(out)
}

/// BlockAdditions 子树里找 BlockAddID==1 的 BlockAdditional 范围。
fn find_block_additional(
    data: &[u8],
    start: usize,
    end: usize,
) -> Result<Option<(usize, usize)>, String> {
    let mut q = Parser { data, pos: start };
    while q.pos < end {
        let Some((id, s, e)) = q.next_element()? else { break };
        q.pos = e;
        if id != ID_BLOCK_MORE_FFMPEG && id != ID_BLOCK_MORE_SPEC {
            continue;
        }
        let mut r = Parser { data, pos: s };
        let mut add_id = None;
        let mut payload = None;
        while r.pos < e {
            let Some((fid, fs, fe)) = r.next_element()? else { break };
            r.pos = fe;
            match fid {
                ID_BLOCK_ADD_ID => add_id = Some(vint_value(data, fs, fe)?),
                ID_BLOCK_ADDITIONAL_FFMPEG | ID_BLOCK_ADDITIONAL_SPEC => {
                    payload = Some((fs, fe))
                }
                _ => {}
            }
        }
        if add_id == Some(1) {
            return Ok(payload);
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset_webm(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../assets/webm")
            .join(name)
    }

    #[test]
    fn vint_读法_与_matroska_规范一致() {
        // size：去掉标记位（0x81→1，0x40 01→1）；id：保留标记位（0x1F43B675 原样）
        assert_eq!(read_ebml_size(&[0x81], 0), Some((1, 1)));
        assert_eq!(read_ebml_size(&[0x40, 0x01], 0), Some((1, 2)));
        assert_eq!(read_ebml_id(&[0x1F, 0x43, 0xB6, 0x75], 0), Some((0x1F43B675, 4)));
        assert_eq!(read_ebml_id(&[0xA3], 0), Some((0xA3, 1)));
        assert_eq!(read_ebml_size(&[0x00], 0), None);
        // 元素体里的无符号整数（TrackNumber/TrackType/BlockAddID）是裸大端，不走 VINT
        assert_eq!(vint_value(&[0x01], 0, 1), Ok(1));
        assert_eq!(vint_value(&[0x00, 0x81], 0, 2), Ok(129));
    }

    #[test]
    fn 真实素材_解析出_vp9_轨与块() {
        let path = asset_webm("wave.webm");
        if !path.exists() {
            eprintln!("[skip] assets/webm/wave.webm 不存在");
            return;
        }
        let mut clip = WebmClip::open(&path).expect("V_VP9 轨应能找到");
        let mut frames = 0;
        let mut alpha_seen = 0;
        while let Some(chunk) = clip.read_chunk().expect("块解析不应出错") {
            frames += 1;
            assert!(!chunk.color.is_empty());
            if chunk.alpha.is_some() {
                alpha_seen += 1;
            }
        }
        assert!(frames > 10, "wave.webm 至少 10 帧，实得 {frames}");
        assert_eq!(frames, alpha_seen, "VP9-alpha 素材每帧都应有 BlockAdditional");
        // rewind 后能重读
        clip.rewind();
        assert!(clip.read_chunk().unwrap().is_some(), "rewind 后应能重读首帧");
    }
}
