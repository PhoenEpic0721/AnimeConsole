//! Bounded, read-only projections of the bound local services.
use super::library::{Series, component_path, path_key};
use super::*;
use crate::site_read::valid_id;
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub(super) struct Torrent {
    pub hash: String,
    pub name: String,
    pub save_path: PathBuf,
    pub state: String,
    pub progress: f64,
}
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub(super) struct Piece {
    pub name: String,
    pub index: u32,
    pub size: i64,
    pub progress: f64,
    pub priority: u32,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Item {
    pub id: String,
    pub name: String,
    pub path: Option<PathBuf>,
    pub parent_index_number: Option<u32>,
    pub index_number: Option<u32>,
    pub index_number_end: Option<u32>,
    pub series_id: Option<String>,
    pub provider_ids: Option<BTreeMap<String, String>>,
    pub lock_data: Option<bool>,
    pub locked_fields: Option<Vec<String>>,
    pub premiere_date: Option<String>,
    pub overview: Option<String>,
    #[serde(default)]
    pub library: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Page {
    items: Vec<Item>,
    total_record_count: usize,
    start_index: Option<usize>,
}
pub(super) type Rules = BTreeMap<String, Json>;
pub(super) struct Index {
    pub by_path: BTreeMap<String, Vec<Item>>,
    pub total: usize,
}
impl Index {
    pub fn series_ids(&self, show: &Series) -> BTreeSet<String> {
        show.episodes
            .values()
            .filter_map(|p| {
                self.lookup(&p.target, show.season, p.number)
                    .ok()
                    .flatten()?
                    .series_id
                    .clone()
            })
            .collect()
    }

    pub fn lookup(&self, p: &Path, season: u32, n: u32) -> R<Option<&Item>> {
        let Some(v) = self.by_path.get(&path_key(p)) else {
            return Ok(None);
        };
        let [item] = v.as_slice() else {
            return Err(Fault("index_duplicate"));
        };
        require(
            item.parent_index_number == Some(season)
                && item.index_number == Some(n)
                && item.index_number_end.is_none_or(|end| end == n),
            "index_mismatch",
        )?;
        Ok(Some(item))
    }
}
pub(super) fn torrent_hash(h: &str) -> bool {
    valid_hex(h, 40) || valid_hex(h, 64)
}
impl Torrent {
    pub fn belongs(&self, s: &Series, c: &Config) -> bool {
        let base = path_key(&s.source_dir(c));
        let here = path_key(&self.save_path);
        here == base
            || here
                .strip_prefix(&base)
                .is_some_and(|v| v.starts_with('\\'))
    }
    pub fn ready(&self) -> bool {
        self.progress == 1.
            && matches!(
                self.state.as_str(),
                "uploading" | "stalledUP" | "pausedUP" | "stoppedUP" | "queuedUP" | "forcedUP"
            )
    }
    pub fn file(&self, f: &Piece) -> R<PathBuf> {
        require(
            self.ready() && f.priority > 0 && f.size > 0 && f.progress == 1.,
            "download_incomplete",
        )?;
        let p = self.save_path.join(component_path(&f.name)?);
        require(crate::nfo_write::valid_path(&p), "path")?;
        Ok(p)
    }
}
impl Config {
    pub(super) fn torrents(&self) -> R<Vec<Torrent>> {
        let mut torrents: Vec<Torrent> = self
            .get(true, "/api/v2/torrents/info")
            .map_err(|_| Fault("qb_unavailable"))?;
        let mut seen = BTreeSet::new();
        require(torrents.len() <= 20000, "qb_limit")?;
        for t in &mut torrents {
            t.hash.make_ascii_lowercase();
            t.save_path = t.save_path.components().collect();
            require(
                torrent_hash(&t.hash)
                    && seen.insert(t.hash.clone())
                    && (0. ..=1.).contains(&t.progress)
                    && !t.state.is_empty(),
                "qb_schema",
            )?;
        }
        torrents.sort_by(|a, b| a.hash.cmp(&b.hash));
        Ok(torrents)
    }
    pub(super) fn pieces(&self, t: &Torrent) -> R<Vec<Piece>> {
        let files: Vec<Piece> = self.qb_files(&t.hash).map_err(|_| Fault("qb_files"))?;
        require(!files.is_empty() && files.len() <= 20000, "qb_incomplete")?;
        let mut names = BTreeSet::new();
        let mut idx = BTreeSet::new();
        for f in &files {
            require(
                f.size >= 0
                    && idx.insert(f.index)
                    && names.insert(f.name.to_lowercase())
                    && (0. ..=1.).contains(&f.progress),
                "qb_schema",
            )?;
            component_path(&f.name)?;
        }
        Ok(files)
    }
    pub(super) fn rules(&self) -> R<Rules> {
        let rules: Rules = self
            .get(true, "/api/v2/rss/rules")
            .map_err(|_| Fault("rules_unavailable"))?;
        require(
            rules.len() <= 10000
                && rules.iter().all(|(n, r)| {
                    !n.is_empty()
                        && r["enabled"].is_boolean()
                        && r["affectedFeeds"]
                            .as_array()
                            .is_some_and(|a| a.iter().all(Json::is_string))
                }),
            "rules_schema",
        )?;
        Ok(rules)
    }
    pub(super) fn feeds(&self) -> R<Json> {
        let feeds: Json = self
            .get(true, "/api/v2/rss/items")
            .map_err(|_| Fault("feeds_unavailable"))?;
        require(feeds.is_object(), "feeds_schema")?;
        Ok(feeds)
    }
    pub(super) fn index(&self) -> R<Index> {
        let mut by_path = BTreeMap::<String, Vec<Item>>::new();
        let mut seen = BTreeSet::new();
        for lib in &self.jellyfin_library_ids {
            let mut offset = 0;
            let mut total = None;
            loop {
                let url = format!(
                    "/Items?UserId={}&ParentId={lib}&Recursive=true&IncludeItemTypes=Episode&Fields=Path,ProviderIds,Overview,Settings&StartIndex={offset}&Limit=100&EnableTotalRecordCount=true",
                    self.jellyfin_user_id
                );
                let page: Page = self
                    .get(false, &url)
                    .map_err(|_| Fault("jellyfin_unavailable"))?;
                let n = page.total_record_count;
                require(
                    total.is_none_or(|t| t == n)
                        && n <= 50000
                        && offset <= n
                        && page.start_index.is_none_or(|i| i == offset)
                        && page.items.len() == (n - offset).min(100),
                    "index_incomplete",
                )?;
                total = Some(n);
                offset += page.items.len();
                for mut item in page.items {
                    require(
                        valid_id(&item.id) && seen.insert(item.id.clone()),
                        "index_duplicate",
                    )?;
                    item.library = lib.clone();
                    let p = item.path.as_deref().ok_or(Fault("index_path"))?;
                    by_path.entry(path_key(p)).or_default().push(item);
                }
                if offset == n {
                    break;
                }
            }
        }
        Ok(Index {
            by_path,
            total: seen.len(),
        })
    }
    pub(super) fn detail(&self, item: &Item) -> R<Json> {
        require(
            self.jellyfin_library_ids.contains(&item.library) && valid_id(&item.id),
            "index_scope",
        )?;
        let url = format!(
            "/Items?UserId={}&ParentId={}&Ids={}&Recursive=true&IncludeItemTypes=Episode&Fields=Path,ProviderIds,Overview,Settings&StartIndex=0&Limit=2&EnableTotalRecordCount=true",
            self.jellyfin_user_id, item.library, item.id
        );
        let result: Json = self
            .get(false, &url)
            .map_err(|_| Fault("jellyfin_unavailable"))?;
        let [one] = result["Items"]
            .as_array()
            .ok_or(Fault("index_incomplete"))?
            .as_slice()
        else {
            return Err(Fault("index_duplicate"));
        };
        let fresh: Item = serde_json::from_value(one.clone())?;
        require(
            result["TotalRecordCount"] == 1
                && fresh.id == item.id
                && fresh.path == item.path
                && fresh.parent_index_number == item.parent_index_number
                && fresh.index_number == item.index_number
                && fresh.index_number_end == item.index_number_end,
            "index_mismatch",
        )?;
        Ok(one.clone())
    }
}
pub(super) fn rule_digest(rule: &Json) -> R<String> {
    let mut content = rule.as_object().ok_or(Fault("rules_schema"))?.clone();
    for k in ["enabled", "lastMatch", "previouslyMatchedEpisodes"] {
        content.remove(k);
    }
    // Re-sort nested objects too, including when linked into Tauri with preserve_order.
    let mut obj = Json::Object(content);
    obj.sort_all_objects();
    Ok(hash(serde_json::to_vec(&obj)?))
}
pub(super) fn feed_present(tree: &Json, url: &str) -> bool {
    tree.as_object().is_some_and(|values| {
        values.values().any(|node| {
            node["url"] == url
                || (node.is_object() && node.get("url").is_none() && feed_present(node, url))
        })
    })
}
