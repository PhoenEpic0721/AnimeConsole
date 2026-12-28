fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, subject, season, episode] if command == "--pending-nfo-read" => {
            let key = anime_field::nfo_catalog::Key {
                subject: subject.to_str().ok_or("invalid subject")?.parse()?,
                season: season.to_str().ok_or("invalid season")?.parse()?,
                episode: episode.to_str().ok_or("invalid episode")?.parse()?,
            };
            match anime_field::probe_pending_nfo(key) {
                Ok(r) => println!("{}", serde_json::to_string(&r)?),
                Err(e) if e.kind() == std::io::ErrorKind::Other => {
                    return Err(e.to_string().into());
                }
                Err(_) => return Err("field read failed".into()),
            }
            return Ok(());
        }
        [command, subject, episode] if command == "--bangumi-check" => {
            let subject = subject.to_str().ok_or("invalid subject")?.parse()?;
            let episode = episode.to_str().ok_or("invalid episode")?.parse::<u32>()?;
            if episode == 0 {
                return Err("invalid episode".into());
            }
            use anime_field::metadata::Episode;
            let result = anime_field::metadata::read_bangumi(subject)?;
            let status = match result.get(&episode) {
                Some(Episode::Available(_)) => "available",
                Some(Episode::MissingTitle) => "missing_title",
                Some(Episode::DuplicateNumber) => "duplicate_number",
                None => "absent",
            };
            let blank = result
                .values()
                .filter(|v| matches!(v, Episode::MissingTitle))
                .count();
            println!(
                "{}",
                serde_json::json!({"subject":subject,"episode":episode,"status":status,"numberedEpisodes":result.len(),"missingTitles":blank,"readOnly":true})
            );
            return Ok(());
        }
        [] => (),
        _ => return Err("unexpected arguments".into()),
    }
    let c = anime_field::read()?;
    println!(
        "{}",
        serde_json::json!({"shows":c.shows.len(),"subscriptions":c.subscriptions,"placements":c.placements,"unresolved":c.unresolved,"pending":c.pending,"conflicts":c.conflicts,"failures":c.failures,"partial":c.recent_partial,"latest":c.runs[0],"lastSuccess":c.last_success,"readOnly":true,"matched":c.comparison.matched,"local":c.comparison.local_preserved,"different":c.comparison.different,"unknown":c.comparison.unknown,"untested":c.comparison.untested,"candidates":c.comparison.candidates})
    );
    Ok(())
}
