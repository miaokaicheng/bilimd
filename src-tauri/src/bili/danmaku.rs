use std::collections::HashMap;

/// 清洗分P段名为弹幕 XML 文件名片段：Windows 非法字符 `<>:"/\|?*` 逐个替换为 `_`，
/// 再剥掉结尾的连续点号与空格。与前端 App.vue 的 sanitize 同口径（两处必须一起改）。
///
/// @param part pagelist 返回的分P段名（可为空串，清洗后仍为空串）
/// @return 可安全用于文件名的清洗结果
/// @author mkc
/// @date 2026-12-27 17:41:20
pub fn sanitize_xml_name(part: &str) -> String {
    let mut s: String = part
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c => c,
        })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    s
}

/// 弹幕 XML 落盘文件名：`{页码三位}-{段名清洗}.xml`，序号规则与媒体文件同页同值。
///
/// @param page 分P页码（1 起）
/// @param part 分P段名（原始值，内部清洗）
/// @return 文件名片段，如 `007-A_B.xml`
/// @author mkc
/// @date 2026-12-27 17:41:20
pub fn xml_file_name(page: u32, part: &str) -> String {
    format!("{:03}-{}.xml", page, sanitize_xml_name(part))
}

/// 弹幕 ASS 落盘文件名：与媒体/XML 同前缀同段名，播放器按同名自动加载。
///
/// @param page 分P页码（1 起）
/// @param part 分P段名（原始值，内部清洗）
/// @return 文件名片段，如 `007-A_B.ass`
/// @author mkc
/// @date 2026-12-27 19:12:00
pub fn ass_file_name(page: u32, part: &str) -> String {
    format!("{:03}-{}.ass", page, sanitize_xml_name(part))
}

/// 单条弹幕的 XML 所需字段（protobuf DanmakuElem 子集）。
///
/// @author mkc
/// @date 2026-12-27 17:31:00
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DanmakuElem {
    /// 弹幕唯一 id（XML p 属性第 8 项）
    pub id: i64,
    /// 出现时间：视频内毫秒数（XML p 属性按秒输出，保留小数）
    pub time_ms: u32,
    /// 发送时间：Unix 秒（XML p 属性第 5 项）
    pub ctime: i64,
    /// 弹幕模式：1-3 滚动、4 底部、5 顶部、6 逆向、7 高级
    pub mode: u32,
    /// 字号
    pub fontsize: u32,
    /// 颜色：0xRRGGBB
    pub color: u32,
    /// 弹幕池：0 普通、1 字幕、2 特殊
    pub pool: u32,
    /// 用户哈希（XML p 属性第 7 项）
    pub midhash: String,
    /// 弹幕文本
    pub content: String,
}

/// protobuf wire format 类型编号：0 varint、1 fixed64、2 长度定界、5 fixed32。
const WT_VARINT: u8 = 0;
const WT_FIXED64: u8 = 1;
const WT_BYTES: u8 = 2;
const WT_FIXED32: u8 = 5;

/// 解析单个弹幕分段的 protobuf 响应体（每段覆盖视频 6 分钟），只取重组 XML
/// 需要的字段（弹幕列表在顶层 field 1，progress 单位毫秒），未知字段按 wire type 跳过。
/// 空字节流返回空列表（该段无弹幕）。
///
/// @param bytes 分段接口响应体原始字节
/// @return 该段弹幕列表；消息里没有 DanmakuElem 字段时为空列表
/// @throws String 字节流截断、varint 超 64 位或字符串字段非 UTF-8
/// @author mkc
/// @date 2026-12-27 17:31:00
pub fn decode_segment(bytes: &[u8]) -> Result<Vec<DanmakuElem>, String> {
    let mut elems = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let (field, wt) = read_tag(bytes, &mut pos)?;
        if field == 1 && wt == WT_BYTES {
            let len = read_varint(bytes, &mut pos)? as usize;
            elems.push(parse_elem(take(bytes, &mut pos, len)?)?);
        } else {
            skip_field(bytes, &mut pos, wt)?;
        }
    }
    Ok(elems)
}

/// 组装经典格式弹幕 XML：固定头 + 每条弹幕一个 `<i p="…">` 节点，文本做 XML 转义。
///
/// @param cid 分 P 的 cid，写入 chatid
/// @param elems 各分段解码出的弹幕（保持传入顺序）
/// @return 可直接落盘的 XML 文本
/// @author mkc
/// @date 2026-12-27 17:31:00
pub fn build_xml(cid: u64, elems: &[DanmakuElem]) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<chatserver>chat.bilibili.com</chatserver><chatid>");
    xml.push_str(&cid.to_string());
    xml.push_str("</chatid><mission>0</mission><maxlimit>0</maxlimit><state>0</state><real_name>0</real_name><source>k-v</source>");
    for e in elems {
        xml.push('\n');
        xml.push_str(&format!(
            "<i p=\"{},{},{},{},{},{},{},{}\" segmode=\"0\">{}</i>",
            fmt_secs(e.time_ms), e.mode, e.fontsize, e.color, e.ctime, e.pool, e.midhash, e.id, xml_escape(&e.content)
        ));
    }
    xml
}

/// 毫秒转 XML 秒数文本：整秒不带小数点，否则保留有效小数位（1175 → "1.175"）。
///
/// @param ms 视频内毫秒
/// @return 秒数文本
/// @author mkc
/// @date 2026-12-27 17:31:00
fn fmt_secs(ms: u32) -> String {
    let frac = ms % 1000;
    if frac == 0 {
        return (ms / 1000).to_string();
    }
    let frac = format!("{frac:03}");
    format!("{}.{}", ms / 1000, frac.trim_end_matches('0'))
}

/// 解析 protobuf DanmakuElem 子消息；未建模字段（权重、action、attrs 等）跳过。
///
/// @param bytes 子消息字节
/// @return 单条弹幕
/// @throws String 见 decode_segment
/// @author mkc
/// @date 2026-12-27 17:31:00
fn parse_elem(bytes: &[u8]) -> Result<DanmakuElem, String> {
    let mut e = DanmakuElem::default();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let (field, wt) = read_tag(bytes, &mut pos)?;
        match (field, wt) {
            (1, WT_VARINT) => e.id = read_varint(bytes, &mut pos)? as i64,
            (2, WT_VARINT) => e.time_ms = read_varint(bytes, &mut pos)? as u32,
            (3, WT_VARINT) => e.mode = read_varint(bytes, &mut pos)? as u32,
            (4, WT_VARINT) => e.fontsize = read_varint(bytes, &mut pos)? as u32,
            (5, WT_VARINT) => e.color = read_varint(bytes, &mut pos)? as u32,
            (8, WT_VARINT) => e.ctime = read_varint(bytes, &mut pos)? as i64,
            (6, WT_BYTES) => e.midhash = read_string(bytes, &mut pos)?,
            (7, WT_BYTES) => e.content = read_string(bytes, &mut pos)?,
            (11, WT_VARINT) => e.pool = read_varint(bytes, &mut pos)? as u32,
            _ => skip_field(bytes, &mut pos, wt)?,
        }
    }
    Ok(e)
}

/// 读取 tag varint，拆出字段号与 wire type。
///
/// @param bytes 字节流
/// @param pos 读游标（就地推进）
/// @return (字段号, wire type)
/// @throws String tag 截断
/// @author mkc
/// @date 2026-12-27 17:31:00
fn read_tag(bytes: &[u8], pos: &mut usize) -> Result<(u32, u8), String> {
    let raw = read_varint(bytes, pos)?;
    Ok(((raw >> 3) as u32, (raw & 0b111) as u8))
}

/// LEB128 varint 读取，最多 10 字节。
///
/// @param bytes 字节流
/// @param pos 读游标（就地推进）
/// @return 无符号值
/// @throws String 数据截断或超过 64 位
/// @author mkc
/// @date 2026-12-27 17:31:00
fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut val = 0u64;
    let mut shift = 0u32;
    loop {
        let b = *bytes.get(*pos).ok_or("protobuf 解析失败：varint 数据截断")?;
        *pos += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= 64 {
            return Err("protobuf 解析失败：varint 超过 64 位".into());
        }
    }
}

/// 按 wire type 跳过一个字段值。
///
/// @param bytes 字节流
/// @param pos 读游标（就地推进到值末尾）
/// @param wt wire type
/// @return Ok 表示已跳过；数据截断或不支持的 wire type（group 3/4）返回 Err
/// @author mkc
/// @date 2026-12-27 17:31:00
fn skip_field(bytes: &[u8], pos: &mut usize, wt: u8) -> Result<(), String> {
    match wt {
        WT_VARINT => {
            read_varint(bytes, pos)?;
            Ok(())
        }
        WT_FIXED64 => {
            take(bytes, pos, 8)?;
            Ok(())
        }
        WT_BYTES => {
            let len = read_varint(bytes, pos)? as usize;
            take(bytes, pos, len)?;
            Ok(())
        }
        WT_FIXED32 => {
            take(bytes, pos, 4)?;
            Ok(())
        }
        _ => Err(format!("protobuf 解析失败：不支持的 wire type {wt}")),
    }
}

/// 读取长度定界的字符串字段。
///
/// @param bytes 字节流
/// @param pos 读游标（就地推进）
/// @return 字段文本
/// @throws String 数据截断或非 UTF-8
/// @author mkc
/// @date 2026-12-27 17:31:00
fn read_string(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = read_varint(bytes, pos)? as usize;
    let raw = take(bytes, pos, len)?;
    String::from_utf8(raw.to_vec()).map_err(|_| "protobuf 解析失败：字符串字段非 UTF-8".into())
}

/// 从字节流按游标截取 n 字节并推进游标。
///
/// @param bytes 字节流
/// @param pos 读游标
/// @param n 截取长度
/// @return 截出的切片
/// @throws String 剩余长度不足 n
/// @author mkc
/// @date 2026-12-27 17:31:00
fn take<'a>(bytes: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], String> {
    let end = pos.checked_add(n).ok_or("protobuf 解析失败：长度字段溢出")?;
    let slice = bytes.get(*pos..end).ok_or("protobuf 解析失败：长度字段超出数据范围")?;
    *pos = end;
    Ok(slice)
}

/// XML 文本转义：& < > " ' 五字符替换为实体。
///
/// @param s 原文
/// @return 转义结果
/// @author mkc
/// @date 2026-12-27 17:31:00
fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// 把勾选页码与 pagelist 的 page→cid 映射整理成抓取计划：排序去重后逐页取 cid。
/// 纯函数便于注入假映射测试；页在映射里缺失视为接口数据异常，直接报错收尾。
///
/// @param pages 任务勾选页码（内部排序去重）
/// @param cid_map pagelist 建出的 page→cid 映射
/// @return (页码, cid) 有序列表
/// @throws String 某页在映射中不存在（弹幕失败（页码）文案）
/// @author mkc
/// @date 2026-12-27 17:41:20
pub fn danmaku_plan(pages: &[u32], cid_map: &HashMap<u32, u64>) -> Result<Vec<(u32, u64)>, String> {
    let mut sorted: Vec<u32> = pages.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut plan = Vec::with_capacity(sorted.len());
    for page in sorted {
        let cid = *cid_map
            .get(&page)
            .ok_or_else(|| format!("弹幕失败（{page}）：分P信息缺少该页 cid"))?;
        plan.push((page, cid));
    }
    Ok(plan)
}

#[cfg(test)]
/// 构造单条弹幕的完整分段字节（跨模块测试注入假段数据用）。
///
/// @author mkc
/// @date 2026-12-27 19:05:00
pub(crate) fn encode_test_segment(id: i64, time_ms: u32, content: &str) -> Vec<u8> {
    let mut e = Vec::new();
    put_varint(&mut e, 1, id as u64);
    put_varint(&mut e, 2, time_ms as u64);
    put_bytes(&mut e, 7, content.as_bytes());
    let mut seg = Vec::new();
    put_bytes(&mut seg, 1, &e);
    seg
}

/// 按 wire format 写 varint tag + 数值，测试手工构造 protobuf 字节用。
///
/// @author mkc
/// @date 2026-12-27 17:31:00
#[cfg(test)]
fn put_varint(buf: &mut Vec<u8>, field: u32, val: u64) {
    write_varint_raw(buf, (field as u64) << 3);
    write_varint_raw(buf, val);
}

/// 按 wire format 写长度定界字段（字符串/子消息）。
///
/// @author mkc
/// @date 2026-12-27 17:31:00
#[cfg(test)]
fn put_bytes(buf: &mut Vec<u8>, field: u32, data: &[u8]) {
    write_varint_raw(buf, ((field as u64) << 3) | WT_BYTES as u64);
    write_varint_raw(buf, data.len() as u64);
    buf.extend_from_slice(data);
}

/// 裸 LEB128 编码（不含 tag）。
///
/// @author mkc
/// @date 2026-12-27 17:31:00
#[cfg(test)]
fn write_varint_raw(buf: &mut Vec<u8>, mut val: u64) {
    loop {
        let b = (val & 0x7F) as u8;
        val >>= 7;
        if val == 0 {
            buf.push(b);
            return;
        }
        buf.push(b | 0x80);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_replaces_all_illegal_chars() {
        assert_eq!(sanitize_xml_name(r#"A<B>C:D"E/F\G|H?I*J"#), "A_B_C_D_E_F_G_H_I_J");
    }

    #[test]
    fn sanitize_strips_trailing_dots_and_spaces() {
        assert_eq!(sanitize_xml_name("尾点..."), "尾点");
        assert_eq!(sanitize_xml_name("尾空格   "), "尾空格");
        assert_eq!(sanitize_xml_name("混合 . ."), "混合");
    }

    #[test]
    fn sanitize_keeps_normal_and_cjk() {
        assert_eq!(sanitize_xml_name("小城花 p01 - 现场版"), "小城花 p01 - 现场版");
        assert_eq!(sanitize_xml_name(""), "");
    }

    #[test]
    fn file_name_formats_page_and_sanitizes_part() {
        // 先替换后剥尾：`A<B>.` 的 `>` 变 `_` 后结尾已不是点，剥不掉
        assert_eq!(xml_file_name(7, "A<B>."), "007-A_B_.xml");
        assert_eq!(xml_file_name(7, "A<>"), "007-A__.xml");
        assert_eq!(xml_file_name(7, "A. "), "007-A.xml");
        assert_eq!(xml_file_name(100, "曲目"), "100-曲目.xml");
        assert_eq!(xml_file_name(1, ""), "001-.xml");
        assert_eq!(ass_file_name(7, "A<>"), "007-A__.ass");
        assert_eq!(ass_file_name(100, "曲目"), "100-曲目.ass");
    }

    #[test]
    fn decodes_segment_with_two_elems_and_skips_unknown_fields() {
        // 手工编码一个含 2 条弹幕的分段：未知字段（顶层 4/5、元素内 7/9/11）必须被跳过
        let mut e1 = Vec::new();
        put_varint(&mut e1, 1, 72057594037927935); // 10 字节大 varint id
        put_varint(&mut e1, 2, 300500); // 多字节 varint time（毫秒）
        put_varint(&mut e1, 3, 1);
        put_varint(&mut e1, 4, 25);
        put_varint(&mut e1, 5, 16777215);
        put_bytes(&mut e1, 6, b"hashabc");
        put_bytes(&mut e1, 7, "第一条弹幕".as_bytes());
        put_varint(&mut e1, 8, 1701234567); // ctime：发送时间戳（秒）
        put_varint(&mut e1, 9, 6); // weight：未建模，跳过
        put_bytes(&mut e1, 10, b"prompt"); // action：未建模，跳过
        put_varint(&mut e1, 11, 0);
        put_bytes(&mut e1, 12, b"72057594037927935"); // idStr：未建模，跳过

        let mut e2 = Vec::new();
        put_varint(&mut e2, 1, 42);
        put_varint(&mut e2, 2, 12500);
        put_varint(&mut e2, 3, 5);
        put_varint(&mut e2, 4, 36);
        put_varint(&mut e2, 5, 255);
        put_bytes(&mut e2, 6, b"h2");
        put_bytes(&mut e2, 7, b"top<&>\"'x");
        put_varint(&mut e2, 11, 2);

        let mut seg = Vec::new();
        put_bytes(&mut seg, 1, &e1);
        put_bytes(&mut seg, 1, &e2);
        put_varint(&mut seg, 4, 2); // 未知顶层 varint 字段
        put_bytes(&mut seg, 5, "未知顶层长度定界字段".as_bytes());
        let mut with_unknown = seg.clone();
        put_varint(&mut with_unknown, 7, 9); // 未知 varint 字段
        put_bytes(&mut with_unknown, 8, "未知长度定界字段".as_bytes());

        let want = vec![
            DanmakuElem {
                id: 72057594037927935,
                time_ms: 300500,
                ctime: 1701234567,
                mode: 1,
                fontsize: 25,
                color: 16777215,
                pool: 0,
                midhash: "hashabc".into(),
                content: "第一条弹幕".into(),
            },
            DanmakuElem {
                id: 42,
                time_ms: 12500,
                ctime: 0,
                mode: 5,
                fontsize: 36,
                color: 255,
                pool: 2,
                midhash: "h2".into(),
                content: "top<&>\"'x".into(),
            },
        ];
        assert_eq!(decode_segment(&seg).unwrap(), want);
        assert_eq!(decode_segment(&with_unknown).unwrap(), want);
        assert_eq!(decode_segment(&[]).unwrap(), vec![]);
    }

    #[test]
    fn build_xml_has_classic_header_and_escaped_items() {
        let elems = vec![
            DanmakuElem {
                id: 42,
                time_ms: 12500,
                ctime: 1701234567,
                mode: 5,
                fontsize: 36,
                color: 255,
                pool: 2,
                midhash: "h2".into(),
                content: "a<b>&\"'c".into(),
            },
            DanmakuElem::default(),
        ];
        let xml = build_xml(987654, &elems);
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(xml.contains("<chatserver>chat.bilibili.com</chatserver><chatid>987654</chatid>"));
        assert!(xml.contains("<mission>0</mission><maxlimit>0</maxlimit><state>0</state><real_name>0</real_name><source>k-v</source>"));
        assert!(xml.contains("<i p=\"12.5,5,36,255,1701234567,2,h2,42\" segmode=\"0\">a&lt;b&gt;&amp;&quot;&apos;c</i>"));
        assert!(xml.ends_with("<i p=\"0,0,0,0,0,0,,0\" segmode=\"0\"></i>"));
        // 转义后正文不得残留未转义的尖括号（除标签本身外）
        assert!(!xml.contains("a<b>"));
    }

    #[test]
    fn decode_segment_rejects_garbage_without_panic() {
        // 截断 varint
        assert!(decode_segment(&[0xFF, 0xFF]).is_err());
        // 长度字段超出数据范围
        assert!(decode_segment(&[0x0A, 0x7F]).is_err());
        // group wire type 3 不支持
        assert!(decode_segment(&[0x1B, 0x00]).is_err());
        // varint 超 64 位（10 个续位字节）
        assert!(decode_segment(&[0x08, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]).is_err());
        // 字符串字段非 UTF-8：元素内 field 7 带 0xC0 0xC1（过长编码）
        assert!(decode_segment(&[0x0A, 0x04, 0x3A, 0x02, 0xC0, 0xC1]).is_err());
        // JSON 错误响应体（HTTP 200 + "{" 开头）不是合法 protobuf
        assert!(decode_segment(b"{\"code\":-400}").is_err());
    }

    #[test]
    fn plan_sorts_dedups_and_maps_cids() {
        let map: HashMap<u32, u64> = [(1u32, 100u64), (2, 200), (3, 300)].into_iter().collect();
        let plan = danmaku_plan(&[3, 1, 2, 1], &map).unwrap();
        assert_eq!(plan, vec![(1, 100), (2, 200), (3, 300)]);
    }

    #[test]
    fn plan_missing_page_reports_page_number() {
        let map: HashMap<u32, u64> = [(1u32, 100u64)].into_iter().collect();
        let err = danmaku_plan(&[1, 9], &map).unwrap_err();
        assert!(err.contains("弹幕失败（9）"), "实际文案：{err}");
    }
}
