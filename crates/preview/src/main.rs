#![forbid(unsafe_code)]
use anime_domain as d;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, IsTerminal, Read, Write},
    process::ExitCode,
};

const LIMIT: usize = 1024 * 1024;
const DEMO: &str = include_str!("../../../examples/demo.json");
const PLANS_DEMO: &str = include_str!("../../../examples/plans.json");
const SUBSCRIPTION_DEMO: &str = include_str!("../../../examples/subscription.json");
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Inspect {
    name: String,
    #[serde(default)]
    context: d::Context,
    season_hint: Option<u32>,
    season_episode_override: Option<i32>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Request {
    Parse(Inspect),
    Plan(d::PlanRequest),
    Plans(d::PlanBatchRequest),
    Coverage(d::CoverageRequest),
    Filters(d::Filters),
    Subscription(Box<d::SubscriptionRequest>),
    Subscriptions(d::SubscriptionBatchRequest),
}
fn evaluate(req: Request) -> d::Result<Value> {
    Ok(match req {
        Request::Parse(v) => {
            let parsed = d::parse(&v.name)?;
            let resolved = d::resolve(
                &parsed,
                &v.context,
                v.season_hint,
                v.season_episode_override,
            );
            json!({"parsed":parsed,"resolved":resolved})
        }
        Request::Plan(v) => json!(d::plan(&v)?),
        Request::Plans(v) => json!(d::plan_batch(&v)?),
        Request::Coverage(v) => json!(d::coverage(&v)?),
        Request::Filters(v) => json!(d::exclusions(&v)?),
        Request::Subscription(v) => json!(d::compile_subscription(&v)?),
        Request::Subscriptions(v) => json!(d::compile_subscription_batch(&v)?),
    })
}
fn reply(line: &[u8]) -> Value {
    let result = serde_json::from_slice(line)
        .map_err(|_| d::Error("invalid_request"))
        .and_then(evaluate);
    match result {
        Ok(data) => json!({"ok":true,"previewOnly":true,"data":data}),
        Err(e) => json!({"ok":false,"previewOnly":true,"error":e.0}),
    }
}
fn stream(mut input: impl BufRead, mut out: impl Write) -> io::Result<bool> {
    let mut ok = true;
    loop {
        let mut line = Vec::new();
        let n = input
            .by_ref()
            .take((LIMIT + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(ok);
        }
        let value = if n > LIMIT {
            if line.last() != Some(&b'\n') {
                input.skip_until(b'\n')?;
            }
            json!({"ok":false,"previewOnly":true,"error":"line_too_long"})
        } else {
            reply(&line)
        };
        ok &= value["ok"] == true;
        writeln!(out, "{value}")?;
        out.flush()?;
    }
}
fn reason(code: &str) -> &str {
    match code {
        "create_best" => "尚未上架，已选出合适的版本",
        "upgrade_revision" => "发现更高修订版",
        "upgrade_preference" => "同版本中字幕或片源更合适",
        "keep_current_higher_version" => "书架版本更高，避免降档",
        "keep_current_metadata_unknown" => "现有版本信息不足",
        "keep_current_metadata_conflict" => "同一来源的版本证据冲突，保留现有版本",
        "keep_current_repack_tie" => "同版本的 REPACK 标记不同",
        "keep_current_not_better" => "没有更好的版本",
        "already_current" => "书架已是所选版本",
        "fractional_episode" => "分数集不能按整数整理",
        "batch_or_range" => "合集或多组集号需要逐文件核对",
        "sidecar_rejected" => "字幕、封面或元数据不参与选版",
        "non_episodic_kind" => "特典、片头或预告不参与正片选版",
        "non_video_rejected" => "非视频或不支持的输入",
        "ambiguous_episode" => "没有可靠的集号",
        "ambiguous_file_aliases" => "同一文件有多个候选名称，需核对来源",
        "season_mismatch" => "与目标季号不一致",
        "unsafe_target_name" => "无法生成安全的目标名",
        "incomplete_download" => "下载尚未完成",
        "not_selected_in_qb" => "未勾选下载",
        "no_eligible_candidate" | "keep_current_no_eligible_candidate" => "没有合格的候选文件",
        other => other,
    }
}
fn label(a: d::Action) -> &'static str {
    use d::Action::*;
    match a {
        Create => "拟上架",
        Replace => "拟换版",
        KeepCurrent => "保留",
        Skip => "跳过",
        Pending => "待核对",
    }
}
fn display(req: &d::PlanRequest) -> d::Result<()> {
    display_plan(d::plan(req)?);
    Ok(())
}
fn display_plan(plan: d::Preview) {
    for ep in plan.episodes {
        let why = ep
            .excluded
            .first()
            .filter(|_| ep.ranked_eligible_keys.is_empty())
            .map_or(ep.reason_code, |e| e.reason_code);
        println!(
            "  {:<4}  S{:02}E{:02}   {}",
            label(ep.action),
            ep.season,
            ep.number,
            reason(why)
        );
        if let Some(target) = ep.target_name {
            println!("          {target}");
        }
        if ep.extension_assumed {
            println!("          暂用 MKV，实际扩展名待核对");
        }
    }
    for row in plan.unassigned {
        println!(
            "  {}   {}    {}",
            label(row.action),
            reason(row.reason_code),
            row.key.split_once('|').map_or("", |p| p.1)
        );
    }
}
fn plans_demo() -> io::Result<()> {
    let req: d::PlanBatchRequest = serde_json::from_str(PLANS_DEMO)?;
    let batch = d::plan_batch(&req).map_err(io::Error::other)?;
    println!("同名番剧预演  ·  《云间》  /  按番剧编号分别选版");
    for plan in batch.results {
        println!("\n番剧编号  {}", plan.show_id);
        if let Some(nfo) = &plan.nfo {
            for row in &nfo.episodes {
                let message = match row.state {
                    "conflict" => "元数据冲突，单独核对，视频选版不变",
                    "missing" => "有元数据缺失",
                    "present" => "已有元数据",
                    _ => "元数据未确认",
                };
                println!("  NFO     S{:02}E{:02}   {message}", row.season, row.number);
            }
        }
        display_plan(plan);
    }
    for name in batch.shared_target_names {
        println!("\n目标名重复  {name}  /  需要核对各自目录，只显示预览。");
    }
    Ok(())
}
fn inspect(name: &str) -> d::Result<()> {
    if name.chars().any(char::is_control) {
        return Err(d::Error("invalid_character"));
    }
    let p = d::parse(name)?;
    let value = |n: Option<u32>| n.map_or_else(|| "未标注".into(), |v| v.to_string());
    println!("\n  {name}");
    println!(
        "  季号 {}    集号 {}    修订 {}    字幕 {}",
        value(p.season),
        p.fractional.clone().unwrap_or_else(|| value(p.episode)),
        value((p.version > 0).then_some(p.version)),
        p.subtitle.label
    );
    let req = d::PlanRequest {
        show_id: "preview".into(),
        context: d::Context {
            romaji_title: "Preview".into(),
            ..Default::default()
        },
        candidates: vec![d::Candidate::sample("preview".into(), name.into())],
        current: vec![],
        nfo_observations: None,
        prefs: Default::default(),
        spec: Default::default(),
    };
    display(&req)
}
fn subscription_demo() -> io::Result<()> {
    let req: d::SubscriptionRequest = serde_json::from_str(SUBSCRIPTION_DEMO)?;
    let result = d::compile_subscription(&req).map_err(io::Error::other)?;
    let p = &result.preview;
    let m = &p.measurements;
    println!(
        "\n订阅预演  ·  《{}》第二季  /  1080p、简体内嵌、MKV",
        result.rule_name
    );
    if !p.snapshot_known {
        println!("  快照无法核实，命中和新增集数未知。");
        return Ok(());
    }
    let count = |n: Option<usize>| n.map_or_else(|| "未知".into(), |v| v.to_string());
    if let (Some(raw), Some(local)) = (&m.coverage, &m.season_episodes) {
        println!(
            "  发布集号 {:?}，换算为季内第 {:?} 集。只表示样本中出现过。",
            raw.all_episodes,
            local.iter().collect::<Vec<_>>()
        );
    }
    println!(
        "  样本 {} 条，命中 {} 条，共 {} 集。排除 {} 条，待核对 {} 条。",
        count(m.total_samples),
        count(m.matched_count),
        count(m.matched_unique_episode_count),
        count(m.excluded_count),
        count(m.unrecognized_count)
    );
    println!(
        "  已有 {} 集，预计新增 {} 集，同集重复 {} 条。",
        count(m.already_owned_episode_count),
        count(m.new_episode_count),
        count(m.duplicate_variant_count)
    );
    for hit in m.episode_winners.iter().flatten() {
        println!(
            "  S{:02}E{:02}   {}",
            hit.season,
            hit.episode,
            hit.winner_item_title.as_deref().unwrap_or("待核对")
        );
    }
    println!(
        "  估计 qB 过滤会放行 {} 条，其中 {} 条与本地要求不符。",
        count(m.qb_filter_passed_count),
        count(m.qb_vs_intent_gap_count)
    );
    for row in m
        .rows
        .iter()
        .flatten()
        .filter(|r| r.qb_filter_pass && r.decision != d::Decision::Matched)
    {
        let why = match row.reason_code {
            "season_mismatch" => "季号不符",
            _ if row.unknown_fields.contains(&"resolution_unknown") => "缺少分辨率",
            _ => "待核对",
        };
        println!("    {why}   {}", row.title);
    }
    if p.draft_only {
        println!("  只能保留为草稿预览。未保存、未启用，也不会发起下载。");
    }
    Ok(())
}
fn run() -> io::Result<bool> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let first = args.first().map(String::as_str);
    if first == Some("--jsonl") && args.len() == 1 {
        return stream(io::stdin().lock(), io::stdout().lock());
    }
    println!(
        "番剧控制台 AC02  {}   |   离线预览",
        env!("CARGO_PKG_VERSION")
    );
    println!("只分析文字，不访问下载器或媒体库，不改动任何文件。\n");
    match first {
        Some("--help" | "-h") => {
            println!(
                "直接打开体验示例，或运行 --demo、--plans-demo、--subscription-demo、--inspect 文件名、--jsonl。"
            )
        }
        Some("--subscription-demo") if args.len() == 1 => subscription_demo()?,
        Some("--plans-demo") if args.len() == 1 => plans_demo()?,
        Some("--inspect") if args.len() > 1 => {
            for name in &args[1..] {
                inspect(name).map_err(io::Error::other)?
            }
        }
        None | Some("--demo") if args.len() <= 1 => {
            println!("合成示例  ·  星港  /  第二季从累计第 49 集开始\n");
            let demo: d::PlanRequest = serde_json::from_str(DEMO)?;
            display(&demo).map_err(io::Error::other)?;
            subscription_demo()?;
            if first.is_none() && io::stdin().is_terminal() {
                println!(
                    "\n输入单个文件名试算。每次独立分析，片名用 Preview，未指定季号时按第一季预览。空行退出。"
                );
                loop {
                    print!("\n文件名 > ");
                    io::stdout().flush()?;
                    let mut line = String::new();
                    io::stdin().read_line(&mut line)?;
                    let name = line.trim();
                    if name.is_empty() {
                        break;
                    }
                    if inspect(name).is_err() {
                        println!("输入无法处理，请检查长度和格式。")
                    }
                }
            }
        }
        _ => {
            eprintln!("参数无效，请运行 --help。");
            return Ok(false);
        }
    }
    Ok(true)
}
fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
