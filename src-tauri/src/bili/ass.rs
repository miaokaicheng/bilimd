//! 弹幕 ASS 字幕生成（纯函数）：PotPlayer 等播放器自动加载与媒体同名的 .ass 渲染弹幕。
//! 滚动轨迹用 \move 从右缘外推到左缘外，顶/底弹幕定点停留；轨道按序号轮转分配，
//! 不做同轨避让模拟——同屏弹幕密度远低于轨道数时碰撞概率低，口径换取实现简单。

use super::danmaku::DanmakuElem;

/// 样式基准字号：弹幕自带 fontsize 为 0（proto3 缺省）时回退此值。
const BASE_FONT_SIZE: u32 = 25;
/// 滚动弹幕停留时长（秒）。
const SCROLL_DUR_S: f64 = 5.5;
/// 顶部/底部弹幕停留时长（秒）。
const FIXED_DUR_S: f64 = 4.5;
/// 滚动轨道数：14 条近似常见 1080p 屏的可容纳滚动行数。
const SCROLL_LANES: usize = 14;
/// 首条滚动轨道的纵向起点（px）。
const LANE_TOP_PX: u32 = 20;
/// 相邻滚动轨道的纵向间距（px），略大于基准字号防止叠字。
const LANE_GAP_PX: u32 = 30;
/// 顶/底弹幕距画面边缘的留白（px）：ASS \pos 原点在左上、y 向下增长，
/// \an8 锚文字顶边故顶部取小 y，\an2 锚文字底边故底部取 height 减小量。
const FIXED_EDGE_PX: u32 = 20;

/// 组装 ASS 全文：头部 Script Info / 单条 Danmaku 样式 / 逐条 Dialogue 事件。
///
/// @param elems 单页全部弹幕（保持传入顺序，轨道按序号轮转）
/// @param width PlayResX（舞台基准宽）
/// @param height PlayResY（舞台基准高）
/// @return ASS 脚本文本（LF 换行）；无弹幕时为仅含头的合法脚本
/// @author mkc
/// @date 2026-12-27 19:12:00
pub fn build_ass(elems: &[DanmakuElem], width: u32, height: u32) -> String {
    let mut out = String::new();
    out.push_str("[Script Info]\n");
    out.push_str("Title: bilimd danmaku\n");
    out.push_str("ScriptType: v4.00+\n");
    out.push_str(&format!("PlayResX: {width}\nPlayResY: {height}\n"));
    out.push_str("WrapStyle: 2\n");
    out.push_str("\n[V4+ Styles]\n");
    out.push_str("Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeThrough, Scaling, Spacing, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    out.push_str(&format!("Style: Danmaku,微软雅黑,{BASE_FONT_SIZE},&HFFFFFF,&HFFFFFF,&H000000,&H000000,0,0,0,0,100,0,1,0,2,10,10,10,1\n"));
    out.push_str("\n[Events]\n");
    out.push_str("Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    for (i, e) in elems.iter().enumerate() {
        out.push_str(&dialogue_line(e, i, width, height));
        out.push('\n');
    }
    out
}

/// 单条弹幕的 Dialogue 行；模式 4 底部、5 顶部定点，其余（1/2/6/7 等）一律按滚动处理。
///
/// @param e 弹幕条目
/// @param index 事件序号（轨道轮转取模用）
/// @param width PlayResX
/// @param height PlayResY
/// @return 不含行尾换行的 Dialogue 行
/// @author mkc
/// @date 2026-12-27 19:12:00
fn dialogue_line(e: &DanmakuElem, index: usize, width: u32, height: u32) -> String {
    let start = e.time_ms as f64 / 1000.0;
    let font = if e.fontsize > 0 { e.fontsize } else { BASE_FONT_SIZE };
    let fs_tag = if font != BASE_FONT_SIZE { format!("\\fs{font}") } else { String::new() };
    let color_tag = format!("\\c{}", ass_color(e.color));
    let text = ass_escape(&e.content);
    match e.mode {
        5 => format!(
            "Dialogue: 0,{},{},Danmaku,,0,0,0,,{{\\an8\\pos({},{}){}{}}}{}",
            fmt_ass_time(start),
            fmt_ass_time(start + FIXED_DUR_S),
            width / 2,
            FIXED_EDGE_PX,
            fs_tag,
            color_tag,
            text
        ),
        4 => format!(
            "Dialogue: 0,{},{},Danmaku,,0,0,0,,{{\\an2\\pos({},{}){}{}}}{}",
            fmt_ass_time(start),
            fmt_ass_time(start + FIXED_DUR_S),
            width / 2,
            height.saturating_sub(FIXED_EDGE_PX),
            fs_tag,
            color_tag,
            text
        ),
        _ => {
            let y = LANE_TOP_PX + (index % SCROLL_LANES) as u32 * LANE_GAP_PX;
            // 文本宽粗估：每字符按字号计（CJK 为主的中文字幕近似全宽，偏保守多滚一点）
            let est_len_px = e.content.chars().count() as u32 * font;
            // \an1 左对齐锚点：起点 x=width 时文字左缘贴在右屏外，整条完整入场
            format!(
                "Dialogue: 0,{},{},Danmaku,,0,0,0,,{{\\an1\\move({},{},-{},{}){}{}}}{}",
                fmt_ass_time(start),
                fmt_ass_time(start + SCROLL_DUR_S),
                width,
                y,
                est_len_px,
                y,
                fs_tag,
                color_tag,
                text
            )
        }
    }
}

/// 颜色十进制 0xRRGGBB → ASS 的 &HBBGGRR&（大写十六进制，BGR 字节序互换）。
///
/// @param color 0xRRGGBB
/// @return 如 `&H0000FF&`（红色 FF0000）
/// @author mkc
/// @date 2026-12-27 19:12:00
fn ass_color(color: u32) -> String {
    let r = (color >> 16) & 0xFF;
    let g = (color >> 8) & 0xFF;
    let b = color & 0xFF;
    format!("&H{:06X}&", (b << 16) | (g << 8) | r)
}

/// 秒数 → ASS 时间 `h:mm:ss.cs`（百分之一秒，四舍五入到厘秒）。
///
/// @param secs 秒（浮点）
/// @return 时间文本
/// @author mkc
/// @date 2026-12-27 19:12:00
fn fmt_ass_time(secs: f64) -> String {
    let centis = (secs * 100.0).round() as u64;
    let cs = centis % 100;
    let total = centis / 100;
    format!("{}:{:02}:{:02}.{:02}", total / 3600, (total / 60) % 60, total % 60, cs)
}

/// 弹幕文本转义：ASS 以花括号包裹控制码，正文花括号换全角避免被解析为标签；
/// 换行统一替换为软换行标签 `\N`（CRLF 视作一个换行，\r 丢弃）；其余字符原样。
///
/// @param s 弹幕原文
/// @return 可安全嵌入 Dialogue Text 段的文本
/// @author mkc
/// @date 2026-12-27 19:12:00
fn ass_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '{' => out.push('｛'),
            '}' => out.push('｝'),
            '\r' => {}
            '\n' => out.push_str("\\N"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bili::danmaku::DanmakuElem;

    fn elem(mode: u32, color: u32, content: &str) -> DanmakuElem {
        DanmakuElem { time_ms: 1234, mode, fontsize: 25, color, content: content.into(), ..Default::default() }
    }

    #[test]
    fn header_sections_present() {
        let ass = build_ass(&[elem(1, 0xFFFFFF, "x")], 1920, 1080);
        assert!(ass.contains("[Script Info]"));
        assert!(ass.contains("Title: bilimd danmaku"));
        assert!(ass.contains("ScriptType: v4.00+"));
        assert!(ass.contains("PlayResX: 1920"));
        assert!(ass.contains("PlayResY: 1080"));
        assert!(ass.contains("WrapStyle: 2"));
        assert!(ass.contains("[V4+ Styles]"));
        assert!(ass.contains("Style: Danmaku,微软雅黑,25,"));
        assert!(ass.contains("[Events]"));
        assert!(ass.contains("Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"));
    }

    #[test]
    fn scroll_dialogue_has_move_and_bgr_color() {
        // 红色 FF0000 → ASS BGR 序 0000FF；\an1 左锚 + 起点 x=width 完整入屏，终点左缘外
        let ass = build_ass(&[elem(1, 16711680, "飘过")], 1920, 1080);
        assert!(ass.contains("Dialogue: 0,0:00:01.23,0:00:06.73,Danmaku,,0,0,0,,{\\an1\\move(1920,20,-50,20)\\c&H0000FF&}飘过"));
    }

    #[test]
    fn top_and_bottom_use_fixed_pos_and_shorter_hold() {
        // \pos 原点在左上：顶部 \an8 取小 y，底部 \an2 取 height−留白
        let top = build_ass(&[elem(5, 0xFFFFFF, "顶")], 1920, 1080);
        assert!(top.contains("{\\an8\\pos(960,20)\\c&HFFFFFF&}顶"));
        assert!(top.contains("0:00:05.73"), "顶部停留 4.5s");
        let bottom = build_ass(&[elem(4, 0xFFFFFF, "底")], 1920, 1080);
        assert!(bottom.contains("{\\an2\\pos(960,1060)\\c&HFFFFFF&}底"));
    }

    #[test]
    fn scroll_lanes_round_robin() {
        let elems = vec![elem(1, 0, "a"), elem(2, 0, "b"), elem(1, 0, "c")];
        let ass = build_ass(&elems, 1920, 1080);
        assert!(ass.contains("\\move(1920,20,"));
        assert!(ass.contains("\\move(1920,50,"));
        assert!(ass.contains("\\move(1920,80,"));
    }

    #[test]
    fn escapes_braces_and_newlines() {
        let ass = build_ass(&[elem(1, 0xFFFFFF, "a{b}c\nd\r\ne")], 1920, 1080);
        assert!(ass.contains("a｛b｝c\\Nd\\Ne"), "实际: {ass}");
        assert!(!ass.contains("{b}"));
    }

    #[test]
    fn fontsize_zero_falls_back_and_nondefault_overrides() {
        let zero = DanmakuElem { time_ms: 0, mode: 1, fontsize: 0, color: 0xFFFFFF, content: "x".into(), ..Default::default() };
        let ass = build_ass(&[zero], 1920, 1080);
        assert!(!ass.contains("\\fs"), "缺省字号走样式基准，不带 \\fs");
        let mut big = elem(1, 0xFFFFFF, "x");
        big.fontsize = 36;
        let ass = build_ass(&[big], 1920, 1080);
        assert!(ass.contains("\\fs36"));
    }

    #[test]
    fn empty_elems_yield_valid_header_only() {
        let ass = build_ass(&[], 1280, 720);
        assert!(ass.contains("[Events]"));
        assert!(!ass.contains("Dialogue:"));
    }

    #[test]
    fn time_formats_carry_and_overflow() {
        assert_eq!(fmt_ass_time(0.0), "0:00:00.00");
        assert_eq!(fmt_ass_time(61.239), "0:01:01.24");
        assert_eq!(fmt_ass_time(3661.0), "1:01:01.00");
    }
}
