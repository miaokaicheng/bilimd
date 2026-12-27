use std::collections::HashMap;
use std::io::Read;

use flate2::bufread::{DeflateDecoder, ZlibDecoder};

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

/// 弹幕响应体解码：`x/v1/dm_list.so` 返回压缩字节，先按 zlib 魔数（0x78 起头）试解，
/// 失败再退 raw deflate，两路都解不出合法 XML 才按明文 UTF-8 兜底。
/// 解压成功但结果不是以 `<` 开头的文本也走下一路——raw deflate 对任意字节流
/// 可能"成功"产出乱码，用 XML 首字符做有效性校验。
///
/// @param bytes 响应体原始字节
/// @return 解码后的 XML 文本
/// @throws String 非受支持压缩格式且非合法 UTF-8
/// @author mkc
/// @date 2026-12-27 17:41:20
pub fn decode_dm_body(bytes: &[u8]) -> Result<String, String> {
    if bytes.first().copied() == Some(0x78) {
        if let Some(text) = accept_xml(zlib_inflate(bytes)) {
            return Ok(text);
        }
    }
    if let Some(text) = accept_xml(raw_inflate(bytes)) {
        return Ok(text);
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|_| "无法解析弹幕响应：既非受支持的压缩格式也非合法 UTF-8 文本".to_string())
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

/// zlib 格式解压（dm_list.so 实际返回 78 9C 头的 zlib 流）。
///
/// @param bytes 压缩字节
/// @return 解压结果；流损坏时返回 io 错误
/// @author mkc
/// @date 2026-12-27 17:41:20
fn zlib_inflate(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    ZlibDecoder::new(bytes).read_to_end(&mut out)?;
    Ok(out)
}

/// raw deflate（无 zlib 头）解压回退路径。
///
/// @param bytes 压缩字节
/// @return 解压结果；流不合法时返回 io 错误
/// @author mkc
/// @date 2026-12-27 17:41:20
fn raw_inflate(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    DeflateDecoder::new(bytes).read_to_end(&mut out)?;
    Ok(out)
}

/// 解压结果有效性校验：能读成 UTF-8 且去前导空白后以 `<` 开头才算 XML。
///
/// @param res 解压结果（io 层失败直接判无效）
/// @return 有效时返回文本，否则 None
/// @author mkc
/// @date 2026-12-27 17:41:20
fn accept_xml(res: std::io::Result<Vec<u8>>) -> Option<String> {
    let text = String::from_utf8(res.ok()?).ok()?;
    text.trim_start().starts_with('<').then_some(text)
}

/// 用 flate2 压缩器现造测试 fixture（不落二进制文件）。
///
/// @author mkc
/// @date 2026-12-27 17:41:20
#[cfg(test)]
fn zlib_compress(text: &str) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    std::io::Write::write_all(&mut enc, text.as_bytes()).unwrap();
    enc.finish().unwrap()
}

/// raw deflate 压缩 fixture。
///
/// @author mkc
/// @date 2026-12-27 17:41:20
#[cfg(test)]
fn raw_deflate_compress(text: &str) -> Vec<u8> {
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    std::io::Write::write_all(&mut enc, text.as_bytes()).unwrap();
    enc.finish().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?><i><d p="1.5,1,25,16777215,0">测试弹幕</d></i>"#;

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
    }

    #[test]
    fn decodes_zlib_stream() {
        let bytes = zlib_compress(SAMPLE_XML);
        assert_eq!(bytes[0], 0x78);
        assert_eq!(decode_dm_body(&bytes).unwrap(), SAMPLE_XML);
    }

    #[test]
    fn decodes_raw_deflate_stream() {
        let bytes = raw_deflate_compress(SAMPLE_XML);
        assert_eq!(decode_dm_body(&bytes).unwrap(), SAMPLE_XML);
    }

    #[test]
    fn plain_utf8_fallback() {
        assert_eq!(decode_dm_body(SAMPLE_XML.as_bytes()).unwrap(), SAMPLE_XML);
    }

    #[test]
    fn invalid_bytes_error() {
        // 非 UTF-8 且非合法 deflate 流：三路全失败必须报错而不是产出乱码
        let bytes: Vec<u8> = vec![0xFF, 0xFE, 0x01, 0x80, 0x81];
        assert!(decode_dm_body(&bytes).is_err());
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
