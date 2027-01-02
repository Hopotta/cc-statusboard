use chrono::{Days, NaiveDate};
use statusboard_domain::*;
use statusboard_pricing::{parse_model_identity, PricingCatalog};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Range {
    Today,
    Days(u32),
    Custom(NaiveDate, NaiveDate),
    #[default]
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Period {
    pub start: NaiveDate,
    pub end: NaiveDate,
}

impl Period {
    pub fn previous(self) -> Option<Self> {
        let len = (self.end - self.start).num_days() + 1;
        Some(Self {
            start: self
                .start
                .checked_sub_days(Days::new(len.try_into().ok()?))?,
            end: self.start.pred_opt()?,
        })
    }

    pub fn contains(self, date: NaiveDate) -> bool {
        (self.start..=self.end).contains(&date)
    }
}

impl Range {
    pub fn bounds(self, latest: &str, today: NaiveDate) -> Option<Period> {
        let end = latest.parse().unwrap_or(today);
        match self {
            Self::Today => Some(Period {
                start: today,
                end: today,
            }),
            Self::Days(n) => Some(Period {
                start: end.checked_sub_days(Days::new(n.saturating_sub(1).into()))?,
                end,
            }),
            Self::Custom(a, b) => Some(Period {
                start: a.min(b),
                end: a.max(b),
            }),
            Self::All => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub range: Range,
    pub agents: BTreeSet<AgentId>,
    pub project: Option<String>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            range: Range::Days(30),
            agents: AgentId::ALL.into(),
            project: None,
        }
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Totals {
    pub tokens: TokenBuckets,
    pub cost: PicoUsd,
    pub unpriced: bool,
    pub tasks: u64,
    pub seconds: u64,
}

impl Totals {
    fn add(&mut self, part: Self) {
        self.tokens.add_assign(&part.tokens);
        self.cost += part.cost;
        self.unpriced |= part.unpriced;
        self.tasks += part.tasks;
        self.seconds += part.seconds;
    }

    pub fn usd(&self) -> Option<f64> {
        (!self.unpriced).then(|| self.cost.to_usd())
    }

    pub fn cache_pct(&self) -> Option<f64> {
        let prompt = self.tokens.prompt_total();
        (prompt != 0).then_some(self.tokens.cache_read as f64 * 100. / prompt as f64)
    }
}

#[derive(Default)]
pub struct Model {
    pub usage: Totals,
    pub agents: BTreeSet<AgentId>,
    pub efforts: BTreeSet<String>,
}

#[derive(Default)]
pub struct Series {
    pub total: Totals,
    pub agents: BTreeMap<AgentId, Totals>,
    pub days: BTreeMap<NaiveDate, Totals>,
}

#[derive(Default)]
pub struct Analysis {
    pub period: Option<Period>,
    pub current: Series,
    pub previous: Option<Series>,
    pub models: Vec<(String, Model)>,
    /// Indices in the shared snapshot. No session timelines are copied.
    pub sessions: Vec<usize>,
    pub project_labels: BTreeMap<String, String>,
    pub projects: BTreeMap<String, usize>,
    pub heat: BTreeMap<NaiveDate, u64>,
    pub hours: [u64; 24],
    pub tools: Vec<(String, u64)>,
    pub categories: Vec<(String, u64)>,
}

pub fn session_date(s: &SessionRecord) -> Option<NaiveDate> {
    statusboard_scanner::extract_utc_day(&s.last_active_at)?
        .parse()
        .ok()
}

fn add_share(day: &mut DailyPoint, agent_id: AgentId, model: &str, tokens: TokenBuckets) {
    day.by_agent
        .entry(agent_id)
        .or_default()
        .add_assign(&tokens);
    if let Some(share) = day
        .model_shares
        .iter_mut()
        .find(|s| s.agent_id == agent_id && s.model_id == model)
    {
        share.tokens.add_assign(&tokens);
    } else {
        day.model_shares.push(DailyModelShare {
            agent_id,
            model_id: model.to_owned(),
            tokens,
        });
    }
}

fn project_days<'a>(sessions: impl Iterator<Item = &'a SessionRecord>) -> Vec<DailyPoint> {
    let mut days = BTreeMap::<NaiveDate, DailyPoint>::new();
    for s in sessions {
        let Some(date) = session_date(s) else {
            continue;
        };
        let mut add_activity = |date: NaiveDate, tasks, seconds| {
            let day = days.entry(date).or_insert_with(|| DailyPoint {
                date: date.to_string(),
                ..Default::default()
            });
            *day.tasks_by_agent.entry(s.agent_id).or_default() += tasks;
            *day.active_sec_by_agent.entry(s.agent_id).or_default() += seconds;
        };
        if s.activity.is_empty() {
            add_activity(date, s.tasks, s.active_seconds);
        } else {
            for a in &s.activity {
                add_activity(a.day.parse().unwrap_or(date), a.tasks, a.seconds);
            }
        }
        if s.token_completeness == TokenCompleteness::Exact {
            if s.usage.is_empty() {
                let target = days.entry(date).or_insert_with(|| DailyPoint {
                    date: date.to_string(),
                    ..Default::default()
                });
                add_share(target, s.agent_id, &s.model_id, s.tokens);
            } else {
                for group in &s.usage {
                    let date = group.day.parse().unwrap_or(date);
                    let target = days.entry(date).or_insert_with(|| DailyPoint {
                        date: date.to_string(),
                        ..Default::default()
                    });
                    let mut sum = TokenBuckets::default();
                    for b in group.buckets() {
                        sum.add_assign(&b);
                    }
                    add_share(target, s.agent_id, &group.model, sum);
                }
            }
        }
    }
    days.into_values().collect()
}

impl Filter {
    pub fn analyze(
        &self,
        snap: &TelemetrySnapshot,
        catalog: &PricingCatalog,
        today: NaiveDate,
    ) -> Analysis {
        let period = self.range.bounds(&snap.max_date, today);
        let prior = period.and_then(Period::previous).filter(|p| {
            snap.min_date
                .parse::<NaiveDate>()
                .is_ok_and(|min| min <= p.start)
        });
        let mut out = Analysis {
            project_labels: snap.project_labels(),
            period,
            previous: prior.map(|_| Series::default()),
            ..Default::default()
        };
        let mut tools = BTreeMap::new();
        for (i, s) in snap.sessions.iter().enumerate() {
            if !self.agents.contains(&s.agent_id) {
                continue;
            }
            if period.is_some_and(|p| {
                let contains = |date: &str| date.parse().is_ok_and(|d| p.contains(d));
                !session_date(s).is_some_and(|d| p.contains(d))
                    && !s.usage.iter().any(|g| contains(&g.day))
                    && !s.activity.iter().any(|a| contains(&a.day))
            }) {
                continue;
            }
            let key = s.project_key();
            *out.projects.entry(key.clone()).or_default() += 1;
            if self.project.as_ref().is_none_or(|project| project == &key) {
                out.sessions.push(i);
                for tool in &s.top_tools {
                    *tools.entry(tool.name.as_str()).or_default() += tool.count;
                }
            }
        }
        let mut categories = BTreeMap::new();
        for agent in &self.agents {
            if let Some(counts) = snap.prompt_category_counts_by_agent.get(agent) {
                for (slug, count) in counts {
                    *categories.entry(slug.as_str()).or_default() += count;
                }
            }
        }
        out.tools = ranked(tools);
        out.categories = ranked(categories);
        for day in &snap.daily_series {
            if let Ok(d) = day.date.parse() {
                let n = day
                    .model_shares
                    .iter()
                    .filter(|m| self.agents.contains(&m.agent_id))
                    .map(|m| m.tokens.total())
                    .sum();
                out.heat.insert(d, n);
            }
        }
        for (agent, hours) in &snap.hourly_tasks_by_agent {
            if self.agents.contains(agent) {
                for (sum, count) in out.hours.iter_mut().zip(hours) {
                    *sum += count;
                }
            }
        }
        let prices = catalog.daily_prices(
            snap.sessions
                .iter()
                .filter(|s| self.project.as_ref().is_none_or(|p| &s.project_key() == p)),
        );
        let scoped;
        let days = if let Some(project) = &self.project {
            scoped = project_days(
                snap.sessions
                    .iter()
                    .filter(|s| &s.project_key() == project && self.agents.contains(&s.agent_id)),
            );
            &scoped
        } else {
            &snap.daily_series
        };
        let mut models = BTreeMap::<String, Model>::new();
        for day in days {
            let Ok(d) = day.date.parse() else { continue };
            let current = period.is_none_or(|p| p.contains(d));
            let series = if current {
                &mut out.current
            } else if prior.is_some_and(|p| p.contains(d)) {
                out.previous.get_or_insert_default()
            } else {
                continue;
            };
            let mut sum = Totals::default();
            for &id in &self.agents {
                let part = Totals {
                    tasks: day.tasks_by_agent.get(&id).copied().unwrap_or(0),
                    seconds: day.active_sec_by_agent.get(&id).copied().unwrap_or(0),
                    ..Default::default()
                };
                if part.tasks > 0 || part.seconds > 0 {
                    series.agents.entry(id).or_default().add(part);
                    sum.add(part);
                }
            }
            for m in day
                .model_shares
                .iter()
                .filter(|m| self.agents.contains(&m.agent_id))
            {
                let (cost, status) = prices.price(&day.date, m);
                let part = Totals {
                    tokens: m.tokens,
                    cost,
                    unpriced: status == PricingStatus::Unpriced && !m.tokens.is_zero(),
                    ..Default::default()
                };
                sum.add(part);
                series.agents.entry(m.agent_id).or_default().add(part);
                if current {
                    let id = parse_model_identity(&m.model_id);
                    let model = models.entry(id.base_model).or_default();
                    model.usage.add(part);
                    model.agents.insert(m.agent_id);
                    model.efforts.extend(id.thinking_effort);
                }
            }
            series.total.add(sum);
            series.days.insert(d, sum);
        }
        out.models = models.into_iter().collect();
        out.models
            .sort_by_key(|(_, m)| std::cmp::Reverse(m.usage.tokens.total()));
        out
    }

    /// Only materialize a scoped snapshot for an explicit report request.
    pub fn report_source<'a>(
        &self,
        snap: &'a TelemetrySnapshot,
    ) -> std::borrow::Cow<'a, TelemetrySnapshot> {
        let Some(project) = &self.project else {
            return std::borrow::Cow::Borrowed(snap);
        };
        let sessions: Vec<_> = snap
            .sessions
            .iter()
            .filter(|s| &s.project_key() == project && self.agents.contains(&s.agent_id))
            .cloned()
            .collect();
        std::borrow::Cow::Owned(TelemetrySnapshot {
            daily_series: project_days(sessions.iter()),
            sessions,
            agents: snap.agents.clone(),
            filter_stats: Default::default(),
            hourly_tasks_by_agent: Default::default(),
            prompt_category_counts_by_agent: Default::default(),
            generated_at: snap.generated_at.clone(),
            schema_version: snap.schema_version,
            from_cache: snap.from_cache,
            scan_duration_ms: snap.scan_duration_ms,
            min_date: snap.min_date.clone(),
            max_date: snap.max_date.clone(),
        })
    }
}

fn ranked(items: BTreeMap<&str, u64>) -> Vec<(String, u64)> {
    let mut rows: Vec<_> = items
        .into_iter()
        .map(|(key, n)| (key.to_owned(), n))
        .collect();
    rows.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_boundaries() {
        let today = "2024-03-01".parse().unwrap();
        let day = Range::Today.bounds("2023-03-04", today).unwrap();
        assert_eq!(day.start, today);
        assert_eq!(day.previous().unwrap().end.to_string(), "2024-02-29");
        let week = Range::Days(7).bounds("2024-02-29", today).unwrap();
        assert_eq!(week.start.to_string(), "2024-02-23");
        assert_eq!(week.previous().unwrap().start.to_string(), "2024-02-16");
        assert_eq!(
            Range::Custom(week.end, week.start).bounds("", today),
            Some(week)
        );
        assert!(Range::All.bounds("", today).is_none());
    }

    #[test]
    fn comparison_excludes_other_sources_and_distinguishes_missing_rates() {
        let day = |date: &str, model: &str| DailyPoint {
            date: date.into(),
            tasks_by_agent: [(AgentId::Cursor, 17), (AgentId::Codex, 2)].into(),
            model_shares: vec![DailyModelShare {
                agent_id: AgentId::Codex,
                model_id: model.into(),
                tokens: TokenBuckets {
                    input: 100,
                    cache_read: 100,
                    ..Default::default()
                },
            }],
            ..Default::default()
        };
        let snap = TelemetrySnapshot {
            daily_series: vec![
                day("2026-01-01", "unknown"),
                day("2026-01-02", "openai/gpt-4o-high"),
            ],
            min_date: "2026-01-01".into(),
            max_date: "2026-01-02".into(),
            sessions: vec![],
            agents: vec![],
            schema_version: 3,
            from_cache: false,
            generated_at: String::new(),
            scan_duration_ms: 0,
            hourly_tasks_by_agent: Default::default(),
            prompt_category_counts_by_agent: Default::default(),
            filter_stats: Default::default(),
        };
        let filter = Filter {
            agents: [AgentId::Codex].into(),
            range: Range::Today,
            project: None,
        };
        let data = filter.analyze(
            &snap,
            &PricingCatalog::load_bundled(),
            snap.max_date.parse().unwrap(),
        );
        assert_eq!(data.current.total.tasks, 2);
        assert_eq!(data.current.total.cache_pct(), Some(50.));
        assert_eq!(data.models[0].0, "gpt-4o");
        assert_eq!(data.previous.unwrap().total.usd(), None);
    }
}
