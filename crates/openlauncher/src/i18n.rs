//! Display strings and translations for the OpenLauncher and BimmerCode Backup Editor windows.
//!
//! Ported verbatim from `ocm/ui_language.py`.

use std::borrow::Cow;

pub const UI_LANGUAGES: &[(&str, &str)] = &[("en", "English"), ("zh-CN", "简体中文")];

#[derive(Debug, Clone, Copy, Default)]
pub struct Translator {
    zh: bool,
}

impl Translator {
    pub fn new(lang: &str) -> Self {
        Self {
            zh: lang == "zh-CN",
        }
    }

    #[allow(dead_code)]
    pub fn is_zh(&self) -> bool {
        self.zh
    }

    pub fn tr<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if !self.zh {
            return Cow::Borrowed(text);
        }
        if let Some(exact) = lookup_zh(text) {
            return Cow::Borrowed(exact);
        }
        if let Some(dynamic) = translate_pattern_zh(text) {
            return Cow::Owned(dynamic);
        }
        if text.contains('\n') {
            let mut changed = false;
            let lines: Vec<&str> = text
                .split('\n')
                .map(|line| {
                    if let Some(t) = lookup_zh(line) {
                        changed = true;
                        t
                    } else {
                        line
                    }
                })
                .collect();
            if changed {
                return Cow::Owned(lines.join("\n"));
            }
        }
        Cow::Borrowed(text)
    }
}

fn translate_pattern_zh(text: &str) -> Option<String> {
    // 1. ^Launch E-Sys (.+) or BimmerCode Backup Editor$
    if let Some(ver) = text
        .strip_prefix("Launch E-Sys ")
        .and_then(|s| s.strip_suffix(" or BimmerCode Backup Editor"))
    {
        if !ver.is_empty() && !ver.contains('\n') {
            return Some(format!("启动 E-Sys {ver} 或 BimmerCode 备份编辑器"));
        }
    }

    // 2. ^E-Sys (.+)\nmain series (.+)$
    // 3. ^Installed (.+)\nAvailable (.+)$
    if let Some((first, second)) = text.split_once('\n') {
        if !second.contains('\n') {
            if let (Some(esys_ver), Some(series)) = (
                first.strip_prefix("E-Sys "),
                second.strip_prefix("main series "),
            ) {
                if !esys_ver.is_empty() && !series.is_empty() {
                    return Some(format!("E-Sys {esys_ver}\n主系列 {series}"));
                }
            }
            if let (Some(inst), Some(avail)) = (
                first.strip_prefix("Installed "),
                second.strip_prefix("Available "),
            ) {
                if !inst.is_empty() && !avail.is_empty() {
                    return Some(format!("已安装 {inst}\n可用 {avail}"));
                }
            }
        }
    }

    // 4. ^Installed (\d[\d.]*)$
    if let Some(ver) = text.strip_prefix("Installed ") {
        let mut bytes = ver.bytes();
        if bytes.next().is_some_and(|b| b.is_ascii_digit())
            && bytes.all(|b| b.is_ascii_digit() || b == b'.')
        {
            return Some(format!("已安装 {ver}"));
        }
    }

    // 5. ^([\d,]+) CAFDs$
    if let Some(count) = text.strip_suffix(" CAFDs") {
        if !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit() || b == b',') {
            return Some(format!("{count} 个 CAFD"));
        }
    }

    // 6. ^([\d,]+) CAFD versions from your backups$
    if let Some(count) = text.strip_suffix(" CAFD versions from your backups") {
        if !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit() || b == b',') {
            return Some(format!("来自备份的 {count} 个 CAFD 版本"));
        }
    }

    // 7. ^(\d+) backups$
    if let Some(count) = text.strip_suffix(" backups") {
        if !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()) {
            return Some(format!("{count} 个备份"));
        }
    }

    // 8. ^Off: (.+)$
    if let Some(rest) = text.strip_prefix("Off: ") {
        if !rest.is_empty() && !rest.contains('\n') {
            return Some(format!("已关闭：{rest}"));
        }
    }

    // 9. ^(\d+) staged change\(s\) belong to the loaded backup\. Discard them\?$
    if let Some(count) =
        text.strip_suffix(" staged change(s) belong to the loaded backup. Discard them?")
    {
        if !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()) {
            return Some(format!("当前备份有 {count} 项已暂存修改。放弃它们吗？"));
        }
    }

    None
}

fn lookup_zh(text: &str) -> Option<&'static str> {
    let translated = match text {
        "OpenLauncher - Open CAFD Map" => "OpenLauncher 中文版 - Open CAFD Map",
        "BimmerCode Backup Editor - Open CAFD Map" => "BimmerCode 备份编辑器 - Open CAFD Map",
        "source checkout" => "源码版本",
        "⌂   Home" => "⌂   首页",
        "Home" => "首页",
        "Start E-Sys, build definitions, stay up to date" => "启动 E-Sys、生成定义并保持更新",
        "⚙   Settings" => "⚙   设置",
        "Settings" => "设置",
        "Paths and options, saved to config.json" => "路径和选项，保存到 config.json",
        "≡   Activity" => "≡   活动",
        "Activity" => "活动",
        "Everything OpenLauncher did this session" => "本次会话中 OpenLauncher 做过的事",
        "OpenLauncher" => "OpenLauncher",
        "Part of the Open CAFD Map project" => "Open CAFD Map 项目的一部分",
        "Top up my gas tank on Ko-fi?" => "请作者喝杯咖啡（Ko-fi）？",
        "OpenLauncher is free. If you paid for it, ask for a refund and download the verified release from GitHub." => {
            "OpenLauncher 是免费的。如果有人向你收费，请要求退款，并从 GitHub 下载经过校验的版本。"
        }
        "Launch" => "启动",
        "Launch E-Sys or BimmerCode Backup Editor" => "启动 E-Sys 或 BimmerCode 备份编辑器",
        "▶  Start E-Sys" => "▶  启动 E-Sys",
        "▶  Start E-Sys (clean boot)" => "▶  启动 E-Sys（干净启动）",
        "BimmerCode Backup Editor" => "BimmerCode 备份编辑器",
        "⚙  Launch options  ▾" => "⚙  启动选项  ▾",
        "E-SYS" => "E-SYS",
        "PSDZDATA" => "PSDZDATA",
        "E-SYS LABELS" => "E-SYS 名称",
        "BACKUP EDITOR" => "备份编辑器",
        "Definitions" => "定义",
        "Build definitions" => "生成定义",
        "Not needed: E-Sys and the BC Backup Editor build on demand" => {
            "通常不需要：E-Sys 和备份编辑器会按需生成"
        }
        "Apply names" => "应用名称",
        "After editing names" => "改完名称后使用",
        "Check contributions" => "检查贡献",
        "Before you contribute" => "提交贡献之前使用",
        "Updates" => "更新",
        "DEFINITIONS (NAMES)" => "定义（名称）",
        "LAUNCHER" => "启动器",
        "Check for updates" => "检查更新",
        "Update now" => "立即更新",
        "Definitions up to date" => "定义已是最新",
        "Working..." => "正在处理...",
        "Check for launcher update" => "检查启动器更新",
        "Update launcher" => "更新启动器",
        "Launcher up to date" => "启动器已是最新",
        "Launcher updates off" => "启动器更新已关闭",
        "Force update" => "强制更新",
        "Back to stable" => "回到稳定版",
        "You're on the v3 preview" => "当前是 v3 预览版",
        "Try the preview" => "试用预览版",
        "Test the next v3 version early; Back to stable returns any time" => {
            "可以提前试用下一版 v3，随时回到稳定版"
        }
        "Workspace" => "工作区",
        "Names" => "名称库",
        "Logs" => "日志",
        "Desktop shortcut" => "桌面快捷方式",
        "Ready." => "就绪。",
        "All features on" => "全部功能已开启",
        "Turn all features on" => "打开全部功能",
        "Clean boot (troubleshooting)    –  start your E-Sys.bat as it is, no OpenLauncher features" => {
            "干净启动（排查问题）    –  原样启动 E-Sys.bat，不加载 OpenLauncher 功能"
        }
        "Clean boot: E-Sys.bat as it is, no OpenLauncher features" => {
            "干净启动：原样运行 E-Sys.bat，不加载 OpenLauncher 功能"
        }
        "Paths" => "路径",
        "E-Sys folder" => "E-Sys 文件夹",
        r"contains E-Sys.bat, jre\ and lib\" => r"其中应有 E-Sys.bat、jre\ 和 lib\",
        "psdzdata folder" => "psdzdata 文件夹",
        "empty = the one E-Sys is set up with" => "留空则使用 E-Sys 已配置的那一份",
        "Main series" => "主系列",
        "Pick your car's main series, or type another code" => "选择车辆主系列，或手工输入其他代码",
        "Reference vehicle" => "参考车型",
        "shortens value labels to what matters for this vehicle class" => "按这个车型缩短取值说明",
        "E-Sys UI scale" => "E-Sys 界面缩放",
        "try 1 if E-Sys's window gets drawn over itself on a scaled display" => {
            "高缩放屏幕上如果窗口叠在一起，试 1"
        }
        "E-Sys language" => "E-Sys 语言",
        "E-Sys's menus and messages, for E-Sys started by OpenLauncher" => {
            "仅作用于 OpenLauncher 启动的 E-Sys 菜单和提示"
        }
        "DB, decrypted cache, definitions, logs (never committed)" => {
            "数据库、解密缓存、定义和日志（不会提交）"
        }
        "BimmerCode backups" => "BimmerCode 备份",
        "optional: folder with your .cod (iOS) or .dat (Android) backups" => {
            "可选：存放 .cod（iOS）或 .dat（Android）备份的文件夹"
        }
        "Cheat sheets" => "速查表",
        "optional: FDL cheat-sheet XMLs (imported locally only)" => "可选：本地导入的 FDL 速查表 XML",
        "ISTA DiagDocDb" => "ISTA DiagDocDb",
        "optional: decrypted DiagDocDb .sqlite (option-code titles)" => {
            "可选：已解密的 DiagDocDb .sqlite（配置码标题）"
        }
        "Browse" => "浏览",
        "Options" => "选项",
        "Export every CAFD version (bigger; otherwise the newest 3 plus the versions in your BimmerCode backups)" => {
            "导出每个 CAFD 版本（体积更大；否则只保留最新 3 个，外加备份里的版本）"
        }
        "Try anyway: allow Cheat Sheet Apply on E-Sys versions OpenLauncher wasn't tested with (tested: 25.x)" => {
            "仍然尝试：允许在未经测试的 E-Sys 版本上应用速查表（已测试：25.x）"
        }
        "Save settings" => "保存设置",
        "Open logs folder" => "打开日志文件夹",
        "Clear" => "清空",
        "Found" => "已找到",
        "Not found" => "未找到",
        "Set the E-Sys folder in Settings" => "请在设置里指定 E-Sys 文件夹",
        "Ready" => "就绪",
        "Check the psdzdata folder" => "请检查 psdzdata 文件夹",
        "Others built on demand" => "其余按需生成",
        "On demand" => "按需生成",
        "Built as you open CAFDs" => "打开 CAFD 时生成",
        "Built when you open it" => "打开编辑器时生成",
        "Definitions built" => "定义已生成",
        "E-Sys default (its own UI.Scale)" => "沿用 E-Sys 自身缩放",
        "1 - no scaling" => "1 - 不缩放",
        "E-Sys default (its own language setting)" => "沿用 E-Sys 自身语言",
        "English" => "英语",
        "German (Deutsch)" => "德语",
        "Name Injection" => "注入名称",
        "Names and value labels in the CAF / FDL trees and the vehicle profile" => {
            "在 CAF / FDL 树和车辆配置里显示名称和取值说明"
        }
        "Build labels on demand" => "按需生成名称",
        "New CAFD versions are labelled in the background" => "新的 CAFD 版本在后台补上名称",
        "Additional Utilities" => "附加工具",
        "Compare NCD, Cheat Sheet, FA Helper and DTC in E-Sys's navigation bar" => {
            "在 E-Sys 导航栏加入比较 NCD、速查表、FA 助手和故障码"
        }
        "FA / SVT auto-backup" => "自动备份 FA / SVT",
        r"Copies every FA / SVT read from the car to FA\FABak and SVT\SVTBak" => {
            r"把从车上读到的 FA / SVT 复制到 FA\FABak 和 SVT\SVTBak"
        }
        "Clean boot" => "干净启动",
        "Settings saved to config.json" => "设置已保存到 config.json",
        "Optional: not set, the shipped option titles are used" => "可选：未设置，使用自带的配置标题",
        "✓ Decrypted DiagDocDb: option titles come from ISTA" => {
            "✓ 已解密的 DiagDocDb：配置标题来自 ISTA"
        }
        "✗ Encrypted (ISTA's own file) or not a database: the shipped option titles are used" => {
            "✗ 仍是加密文件或不是数据库：改用自带的配置标题"
        }
        "✗ File not found: the shipped option titles are used" => {
            "✗ 找不到文件：改用自带的配置标题"
        }
        "✗ Not ISTA's DiagDocDb: the shipped option titles are used" => {
            "✗ 不是 ISTA 的 DiagDocDb：改用自带的配置标题"
        }
        "✗ Can't be read: the shipped option titles are used" => "✗ 无法读取：改用自带的配置标题",
        "file not found" => "找不到文件",
        "not a plain SQLite database: ISTA's own DiagDocDb is encrypted, and only a decrypted copy works" => {
            "不是明文 SQLite 数据库：ISTA 自带的 DiagDocDb 是加密的，只有解密后的副本才能用"
        }
        "doesn't have ISTA's option table (XEP_SALAPAS): not a DiagDocDb" => {
            "没有 ISTA 的配置表（XEP_SALAPAS）：不是 DiagDocDb"
        }
        "Wait for the current task to finish first." => "请先等当前任务完成。",
        "Close E-Sys first: it runs Open CAFD Map's files from this install, and the update replaces them." => {
            "请先关闭 E-Sys。它正在使用本安装目录里的文件，更新会替换这些文件。"
        }
        "Set the E-Sys folder first (it is used to decrypt your psdzdata)." => {
            "请先设置 E-Sys 文件夹（解密 psdzdata 需要它）。"
        }
        "You don't need a full build anymore." => "现在不需要再做全量生成。",
        "The Backup Editor doesn't need a full build anymore." => "备份编辑器现在不需要全量生成。",
        "• E-Sys: OpenLauncher names each CAFD the first time you open it." => {
            "• E-Sys：第一次打开某个 CAFD 时，OpenLauncher 会给它补上名称。"
        }
        "• E-Sys: Build labels on demand is off in Launch options, so E-Sys only shows names for CAFDs a full build has built. Turn it on and you don't need this." => {
            "• E-Sys：启动选项里的“按需生成名称”已关闭，所以只有全量生成过的 CAFD 才有名称。打开该选项后就不必做全量生成。"
        }
        "• BimmerCode Backup Editor: when you open it or import backups, it builds definitions for only the CAFDs in your backups, usually in under a minute." => {
            "• BimmerCode 备份编辑器：打开或导入备份时，只为备份里的 CAFD 生成定义，通常不到一分钟。"
        }
        "A full build reads every CAFD in your psdzdata for one main series and can take half an hour or more. It's only needed for the command-line search tools." => {
            "全量生成会读取该主系列在 psdzdata 里的每个 CAFD，可能要半小时或更久。只有命令行搜索工具才需要。"
        }
        "Run a full build anyway?" => "仍然做全量生成吗？",
        "E-Sys" => "E-Sys",
        "E-Sys is already running" => "E-Sys 已在运行",
        "An E-Sys window is already open. Two E-Sys instances can conflict (PsdZ). Start another one anyway?" => {
            "已经有一个 E-Sys 窗口。同时开两个可能冲突（PsdZ）。仍然再启动一个吗？"
        }
        "Start E-Sys" => "启动 E-Sys",
        "Start E-Sys (clean boot)" => "启动 E-Sys（干净启动）",
        "BimmerCode Backup Editor started." => "已启动 BimmerCode 备份编辑器。",
        "Refresh" => "刷新",
        "Diff 2 selected backups" => "对比选中的两个备份",
        "Check originals" => "检查原始备份",
        "Open out folder" => "打开输出文件夹",
        "Import new backups from source folder" => "从源文件夹导入新备份",
        "Select a backup on the left." => "请在左侧选择一个备份。",
        "Backups (ctrl-click two for Diff)" => "备份（按住 Ctrl 点两个可对比）",
        "Search" => "搜索",
        "Group" => "分组",
        "named only" => "仅已命名",
        "staged only" => "仅已暂存",
        "Apply filter" => "应用筛选",
        "Values (* = current, double-click to stage)" => "取值（* 为当前值，双击即可暂存）",
        "Stage selected value" => "暂存所选取值",
        "Custom value (hex, e.g. 01000B5A... or 01, 00, 0B, 5A, ...)" => {
            "自定义值（十六进制，例如 01000B5A... 或 01, 00, 0B, 5A, ...）"
        }
        "allow values outside the CAFD's list" => "允许 CAFD 列表以外的值",
        "Stage custom" => "暂存自定义值",
        "Staged changes (for the loaded backup)" => "已暂存的修改（针对当前打开的备份）",
        "Remove" => "移除",
        "Clear all" => "全部清除",
        "Note (saved in the .txt log next to the new backup)" => {
            "备注（会写到新备份旁边的 .txt 日志）"
        }
        "Write new backup" => "写出新备份",
        "New backups keep the source backup's signature block. Restore one low-risk change first (see docs/BC_EDITOR.md). Originals are never modified." => {
            "新备份会保留源备份的签名块。请先恢复一项低风险修改（见 docs/BC_EDITOR.md）。原始备份不会被改动。"
        }
        "Preparing definitions for your backups ..." => "正在为备份准备定义...",
        "Discard staged changes?" => "放弃已暂存的修改？",
        "The definitions for your backups aren't ready yet." => "备份所需的定义还没准备好。",
        "Not in definition DB" => "定义库里没有",
        "Nothing to write" => "没有可写出的内容",
        "Load a backup and stage at least one change." => "请先加载备份，并至少暂存一项修改。",
        "Write new backup?" => "写出新备份？",
        r"A NEW backup is written to out\ (the source is not changed). Continue?" => {
            r"新备份会写到 out\（源文件不会改动）。继续吗？"
        }
        "Write failed" => "写出失败",
        "New backup written" => "已写出新备份",
        "Diff" => "对比",
        "Ctrl-click exactly two backups (same ECU / CAFD version)." => {
            "请按住 Ctrl，正好选择两个备份（同一 ECU / CAFD 版本）。"
        }
        "Not editable" => "不能编辑",
        "SYSTEM (signature) datagroups can't be edited." => "SYSTEM（签名）数据组不能编辑。",
        "Invalid value" => "无效的值",
        "Select a parameter first." => "请先选择一个参数。",
        "Type or paste a value into the custom value box first." => {
            "请先在自定义值框里输入或粘贴一个值。"
        }
        "src" => "来源",
        "diag" => "地址",
        "ecu" => "ECU",
        "cafd" => "CAFD",
        "date" => "日期",
        "grp" => "组",
        "name" => "名称",
        "value" => "值",
        "label" => "说明",
        "staged" => "已暂存",
        "hex" => "十六进制",
        "param" => "参数",
        "old" => "原值",
        "new" => "新值",
        "X3, X4 (G01/G02), X3 M, X4 M" => "X3、X4（G01/G02）、X3 M、X4 M",
        "X5, X6 (G05/G06), X5 M, X6 M" => "X5、X6（G05/G06）、X5 M、X6 M",
        "X7 (G07)" => "X7（G07）",
        "iX3 (G08)" => "iX3（G08）",
        "7 Series (G11/G12)" => "7系（G11/G12）",
        "8 Series (G14/G15/G16), M8" => "8系（G14/G15/G16）、M8",
        "3/4 Series, i4, M3/M4 (G20/G21/G22/G23/G26/G28/G8x)" => {
            "3/4系、i4、M3/M4（G20/G21/G22/G23/G26/G28/G8x）"
        }
        "Z4 (G29)" => "Z4（G29）",
        "5/6 Series (G30/G31/G32), M5" => "5/6系（G30/G31/G32）、M5",
        "5 Series long (G38)" => "长轴5系（G38）",
        "2 Series Coupé, M2 (G42/G87)" => "2系双门、M2（G42/G87）",
        "5 Series (G60)" => "5系（G60）",
        "7 Series (G70)" => "7系（G70）",
        "Supra (J29)" => "Supra（J29）",
        "2 Series Active Tourer (U06)" => "2系 Active Tourer（U06）",
        "7 Series (F01/F02)" => "7系（F01/F02）",
        "5/6 Series (F10-F13, F06), M5/M6" => "5/6系（F10-F13、F06）、M5/M6",
        "X5/X6 (F15/F16), X5 M/X6 M" => "X5/X6（F15/F16）、X5 M/X6 M",
        "1/2 Series (F20-F23), M2" => "1/2系（F20-F23）、M2",
        "X3/X4 (F25/F26)" => "X3/X4（F25/F26）",
        "3/4 Series (F30-F36), M3/M4" => "3/4系（F30-F36）、M3/M4",
        "1 Series (F40), 2 Gran Coupé (F44)" => "1系（F40）、2系 Gran Coupé（F44）",
        "2 Active/Gran Tourer (F45/F46)" => "2系 Active/Gran Tourer（F45/F46）",
        "MINI (F54-F60)" => "MINI（F54-F60）",
        "i3 (I01)" => "i3（I01）",
        "iX (I20)" => "iX（I20）",
        r"Contains E-Sys.bat, jre\ and lib\" => r"其中应有 E-Sys.bat、jre\ 和 lib\",
        "Empty = the one E-Sys is set up with" => "留空则使用 E-Sys 已配置的那一份",
        "Shortens value labels to what matters for this vehicle class" => "按这个车型缩短取值说明",
        "Try 1 if E-Sys's window gets drawn over itself on a scaled display" => {
            "高缩放屏幕上如果窗口叠在一起，试 1"
        }
        "Optional: folder with your .cod (iOS) or .dat (Android) backups" => {
            "可选：存放 .cod（iOS）或 .dat（Android）备份的文件夹"
        }
        "Optional: FDL cheat-sheet XMLs (imported locally only)" => "可选：本地导入的 FDL 速查表 XML",
        "OpenLauncher language" => "OpenLauncher 界面语言",
        "Save settings and restart OpenLauncher to switch languages" => {
            "保存设置并重新启动 OpenLauncher 后生效"
        }
        "Off: " => "已关闭：",
        _ => return None,
    };
    Some(translated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_passthrough() {
        let t = Translator::new("en");
        assert!(!t.is_zh());
        assert_eq!(t.tr("Launch"), "Launch");
        assert_eq!(t.tr("12 backups"), "12 backups");
    }

    #[test]
    fn chinese_exact_and_patterns() {
        let t = Translator::new("zh-CN");
        assert!(t.is_zh());
        assert_eq!(t.tr("Home"), "首页");
        assert_eq!(
            t.tr(r"contains E-Sys.bat, jre\ and lib\"),
            r"其中应有 E-Sys.bat、jre\ 和 lib\"
        );
        assert_eq!(
            t.tr("Launch E-Sys 25.10 or BimmerCode Backup Editor"),
            "启动 E-Sys 25.10 或 BimmerCode 备份编辑器"
        );
        assert_eq!(
            t.tr("E-Sys 25.10\nmain series S18A"),
            "E-Sys 25.10\n主系列 S18A"
        );
        assert_eq!(
            t.tr("Installed 3.0.1\nAvailable 3.0.2"),
            "已安装 3.0.1\n可用 3.0.2"
        );
        assert_eq!(t.tr("Installed 3.0.1"), "已安装 3.0.1");
        assert_eq!(t.tr("1,234 CAFDs"), "1,234 个 CAFD");
        assert_eq!(
            t.tr("42 CAFD versions from your backups"),
            "来自备份的 42 个 CAFD 版本"
        );
        assert_eq!(t.tr("7 backups"), "7 个备份");
        assert_eq!(t.tr("Off: Additional Utilities"), "已关闭：Additional Utilities");
        assert_eq!(
            t.tr("3 staged change(s) belong to the loaded backup. Discard them?"),
            "当前备份有 3 项已暂存修改。放弃它们吗？"
        );
        assert_eq!(
            t.tr("You don't need a full build anymore.\n\nRun a full build anyway?"),
            "现在不需要再做全量生成。\n\n仍然做全量生成吗？"
        );
        assert_eq!(t.tr("Unknown untranslated string"), "Unknown untranslated string");
    }
}
