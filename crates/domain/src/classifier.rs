use regex::RegexSet;
use std::sync::OnceLock;

/// Prompt intent classifier ruleset version (`v1`). Bump whenever category regexes change.
pub const PROMPT_CLASSIFIER_VERSION: &str = "v1";

const RAW_RULES: &[(&str, &str, &[&str])] = &[
    (
        "debug",
        "Debug / fix",
        &[
            r"\bbug\b",
            r"\bfix\b",
            r"\berror\b",
            r"\bcrash\b",
            r"\bbroken\b",
            r"why is .* not",
            r"doesn't work",
            r"fails to",
            r"报错",
            r"崩溃",
            r"修复",
            r"问题",
            r"失败",
            r"排查",
            r"怎么回事",
            r"什么情况",
            r"闪退",
            r"卡在那",
            r"没反应",
            r"崩了",
            r"异常",
            r"用不了",
            r"跑不通",
            r"怎么解决",
            r"解决了",
            r"修吧",
            r"修一下",
            r"修好",
            r"坏了",
            r"不对劲",
        ],
    ),
    (
        "continue",
        "Continue / ack",
        &[
            r"^继续\b",
            r"^接着\b",
            r"^(好了?|好的?|可以了?|确认|弄好了?)\b",
            r"^(已填入|已写入|已更新|算了|说中文|没毛病|效果很好|连接好了|开完会了)\b",
            r"^(ok|hello)\b",
            r"^方案\s?[0-9a-cＡ-Ｃ]{1,2}\b",
        ],
    ),
    (
        "git",
        "Git operations",
        &[
            r"commit",
            r"push",
            r"merge",
            r"revert",
            r"回退",
            r"回滚",
            r"分支",
            r"分枝",
            r"gitee",
            r"github",
            r"git ?init",
            r"gitignore",
            r"worktree",
            r"合并.{0,8}(main|worktree)",
            r"合并吧",
        ],
    ),
    (
        "run",
        "Run / execute",
        &[
            r"^(帮我)?(启动|重启|运行|跑|开一下|开启|执行)",
            r"跑一下",
            r"怎么(启动|运行|跑)",
            r"帮我导出",
            r"转换成",
            r"转成",
            r"部署",
        ],
    ),
    (
        "ui",
        "UI / style tweak",
        &[
            r"前端|界面|样式|字体|字号|颜色|布局|居中|对齐|边框|滚动条|按钮",
            r"输入框|header|footer|折叠|展开|悬浮|气泡|遮挡|渐变|透明|模糊",
            r"宽度|高度|加宽|收窄|太窄|太宽|太矮|增高|间隔|往左|往右|往下|往上",
            r"美观|难看|好看|不协调",
        ],
    ),
    (
        "maintain",
        "Cleanup / system",
        &[
            r"缓存",
            r"杀掉",
            r"杀进程",
            r"残留进程",
            r"清理",
            r"C盘",
            r"磁盘",
            r"内存占用",
            r"内存不够",
            r"占用情况",
            r"驱动",
        ],
    ),
    (
        "report",
        "Docs / reports",
        &[
            r"readme",
            r"changelog",
            r"\.md\b",
            r"md文件",
            r"更新到",
            r"写成",
            r"总结成",
            r"记录到",
            r"分析报告",
            r"周报",
            r"讲稿",
            r"组会",
            r"导师",
            r"汇报",
        ],
    ),
    (
        "refactor",
        "Refactor",
        &[
            r"\brefactor\b",
            r"\brestructur",
            r"\breorganiz",
            r"\bcleanup\b",
            r"重构",
            r"整理",
            r"清理",
            r"优化",
            r"改成",
            r"改为",
            r"改一下",
            r"改回",
            r"调整",
            r"删掉",
            r"删除",
            r"去掉",
            r"移除",
            r"清掉",
            r"更新",
        ],
    ),
    (
        "feature",
        "New feature",
        &[
            r"\badd\b.*\bfeature\b",
            r"\bimplement\b",
            r"\bcreate\b",
            r"\bbuild\b",
            r"加.*功能",
            r"实现",
            r"创建",
            r"添加",
            r"写一个",
            r"写一篇",
            r"帮我写",
            r"做一个",
            r"做个",
            r"加上",
            r"加一个",
            r"加进",
            r"生成",
            r"接入",
            r"引入",
        ],
    ),
    (
        "explain",
        "Explain / docs",
        &[
            r"\bexplain\b",
            r"\bwhat does\b",
            r"\bhow does\b",
            r"\bdocs?\b",
            r"说明",
            r"解释",
            r"文档",
            r"介绍",
            r"总结",
            r"梳理",
            r"捋一",
            r"概括",
            r"什么意思",
            r"是啥",
            r"有什么区别",
            r"怎么用",
            r"如何使用",
            r"教我",
            r"代表什么",
            r"含义",
            r"说人话",
            r"没看懂",
        ],
    ),
    (
        "plan",
        "Plan / design",
        &[
            r"\bplan\b",
            r"\bdesign\b",
            r"\barchitect",
            r"\bschema\b",
            r"规划",
            r"设计",
            r"架构",
            r"方案",
            r"计划",
        ],
    ),
    (
        "review",
        "Review / test",
        &[
            r"\breview\b",
            r"\btest\b",
            r"\bcheck\b",
            r"\bverify\b",
            r"审查",
            r"测试",
            r"检查",
            r"验证",
            r"看看.{0,24}(?:是否|正常|结果|怎么样)",
            r"有没有(?:问题|错误|差异)",
        ],
    ),
    (
        "config",
        "Config / setup",
        &[
            r"\bconfigur",
            r"\bset up\b",
            r"\bsetup\b",
            r"\binstall\b",
            r"配置",
            r"安装",
            r"端口",
            r"代理",
            r"\bproxy\b",
            r"初始化",
            r"环境变量",
            r"设置为",
            r"设置成",
        ],
    ),
    (
        "explore",
        "Explore",
        &[
            r"\bfind\b",
            r"\bsearch\b",
            r"\bwhere\b",
            r"\bwhich\b",
            r"找",
            r"搜索",
            r"在哪",
            r"哪些",
            r"多少",
            r"几个",
            r"有没有",
            r"帮我看看",
            r"看看",
        ],
    ),
];

struct CompiledRules {
    set: RegexSet,
    slugs: Vec<&'static str>,
}

static COMPILED_RULES: OnceLock<CompiledRules> = OnceLock::new();

fn rules() -> &'static CompiledRules {
    COMPILED_RULES.get_or_init(|| {
        let combined: Vec<String> = RAW_RULES
            .iter()
            .map(|(_, _, raw_patterns)| {
                let inner = raw_patterns
                    .iter()
                    .map(|p| format!("(?:{p})"))
                    .collect::<Vec<_>>()
                    .join("|");
                format!("(?i)(?:{inner})")
            })
            .collect();
        let set = RegexSet::new(&combined).expect("all prompt classifier regex rules are valid");
        let slugs = RAW_RULES.iter().map(|(slug, _, _)| *slug).collect();
        CompiledRules { set, slugs }
    })
}

pub fn prompt_category_definitions() -> Vec<(&'static str, &'static str)> {
    let mut out: Vec<(&'static str, &'static str)> =
        RAW_RULES.iter().map(|(s, l, _)| (*s, *l)).collect();
    out.push(("other", "Other"));
    out
}

/// Classify a user prompt into one of the canonical slugs.
/// Raw prompt text is NEVER stored after classification.
pub fn classify_prompt(text: &str) -> &'static str {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "other";
    }
    let compiled = rules();
    compiled
        .set
        .matches(trimmed)
        .into_iter()
        .next()
        .and_then(|idx| compiled.slugs.get(idx).copied())
        .unwrap_or("other")
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::Regex;

    #[test]
    fn matches_python_precedence() {
        assert_eq!(classify_prompt("帮我修复这个报错 bug"), "debug");
        assert_eq!(classify_prompt("更新 README.md"), "report");
        assert_eq!(classify_prompt("继续"), "continue");
        assert_eq!(classify_prompt("帮我实现一个新的导出功能"), "feature");
        assert_eq!(classify_prompt("调整按钮对齐和毛玻璃样式"), "ui");
        assert_eq!(classify_prompt("git commit and push"), "git");
        assert_eq!(classify_prompt(""), "other");
    }

    #[test]
    fn regex_set_matches_individual_rule_precedence_exactly() {
        let samples = [
            "帮我修复这个报错 bug",
            "更新 README.md",
            "继续",
            "方案 1",
            "git commit and push",
            "帮我启动服务",
            "前端界面居中对齐调整",
            "清理C盘缓存",
            "重构这个模块并优化",
            "帮我实现一个新的导出功能",
            "解释一下这段代码什么意思",
            "设计一下新架构方案",
            "审查并测试结果是否正常",
            "配置代理端口和环境变量",
            "帮我看看这个文件在哪",
            "completely unrelated random prompt xyz",
            "",
        ];
        for sample in samples {
            let trimmed = sample.trim();
            let mut expected = "other";
            if !trimmed.is_empty() {
                'outer: for (slug, _, patterns) in RAW_RULES {
                    for p in *patterns {
                        if Regex::new(&format!("(?i){p}")).unwrap().is_match(trimmed) {
                            expected = slug;
                            break 'outer;
                        }
                    }
                }
            }
            assert_eq!(classify_prompt(sample), expected, "mismatch for: {sample}");
        }
    }
}
