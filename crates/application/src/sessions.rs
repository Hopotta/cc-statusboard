use std::sync::Arc;
type Rows = Arc<Vec<(usize, State)>>;
use statusboard_domain::{
    AgentId, LiveSessionState as State, LiveTelemetryState, SessionRecord, TelemetrySnapshot,
};
use std::collections::HashMap;

pub fn find_session<'a>(snapshot: &'a TelemetrySnapshot, key: &str) -> Option<&'a SessionRecord> {
    let (agent, id) = key.split_once(':')?;
    snapshot
        .sessions
        .iter()
        .find(|s| s.agent_id.as_str() == agent && s.id == id)
}

/// Rows borrow no storage from a previous snapshot. Selection survives inserts
/// and reorderings by matching the provider and its session ID together.
#[derive(Default)]
pub struct SessionList {
    rows: Rows,
    selected: Option<(AgentId, String)>,
    position: usize,
    valid: bool,
}

impl SessionList {
    pub fn invalidate(&mut self) {
        self.valid = false;
    }
    pub fn reset(&mut self) {
        self.selected = None;
        self.valid = false;
    }
    pub fn select(&mut self, position: usize, record: &SessionRecord) {
        self.position = position;
        if !self
            .selected
            .as_ref()
            .is_some_and(|(agent, id)| *agent == record.agent_id && id == &record.id)
        {
            self.selected = Some((record.agent_id, record.id.clone()));
        }
    }
    pub fn rows(
        &mut self,
        snapshot: &TelemetrySnapshot,
        scope: &[usize],
        live: &LiveTelemetryState,
        query: &str,
        state: Option<State>,
    ) -> (Rows, usize) {
        if !self.valid {
            let rows = Arc::make_mut(&mut self.rows);
            rows.clear();
            self.position = 0;
            let states: HashMap<_, _> = live
                .active_sessions
                .iter()
                .map(|s| ((s.agent_id, s.id.as_str()), s.status))
                .collect();
            let q = query.trim().to_lowercase();
            for &i in scope {
                let s = &snapshot.sessions[i];
                let status = states
                    .get(&(s.agent_id, s.id.as_str()))
                    .copied()
                    .unwrap_or(State::Idle);
                if state.is_some_and(|v| v != status) {
                    continue;
                }
                if !q.is_empty()
                    && ![
                        s.project.as_str(),
                        &s.project_path,
                        &s.model_id,
                        &s.id,
                        s.agent_id.display_name(),
                    ]
                    .into_iter()
                    .chain(s.top_tools.iter().map(|t| t.name.as_str()))
                    .any(|v| v.to_lowercase().contains(&q))
                {
                    continue;
                }
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|(agent, id)| *agent == s.agent_id && id == &s.id)
                {
                    self.position = rows.len();
                }
                rows.push((i, status));
            }
            self.valid = true;
        }
        (self.rows.clone(), self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Filter, Range};
    use statusboard_domain::{TokenBuckets, TokenCompleteness, ToolCount};
    use statusboard_pricing::PricingCatalog;

    #[test]
    fn empty_results_are_cached_until_invalidated() {
        let snapshot = fixture();
        let live = LiveTelemetryState::default();
        let mut list = SessionList::default();
        let read = |list: &mut SessionList| list.rows(&snapshot, &[0], &live, "missing", None).0;
        let rows = read(&mut list);
        assert!(rows.is_empty());
        assert!(Arc::ptr_eq(&rows, &read(&mut list)));
        list.invalidate();
        assert!(!Arc::ptr_eq(&rows, &read(&mut list)));
    }

    fn fixture() -> TelemetrySnapshot {
        let sessions = (0..2000)
            .map(|i| SessionRecord {
                additional_sources: Vec::new(),
                activity: Default::default(),
                usage: Default::default(),
                id: (i / 2).to_string(),
                agent_id: if i % 2 == 0 {
                    AgentId::Codex
                } else {
                    AgentId::Cursor
                },
                project: if i < 200 { "alpha" } else { "beta" }.into(),
                project_path: String::new(),
                source_path: None,
                model_id: "unknown".into(),
                started_at: "2026-02-28T23:55:00Z".into(),
                last_active_at: "2026-03-01T00:05:00Z".into(),
                tasks: 1,
                active_seconds: 600,
                subagent_files: 0,
                tokens: TokenBuckets {
                    input: 100,
                    ..Default::default()
                },
                token_completeness: if i % 2 == 0 {
                    TokenCompleteness::Exact
                } else {
                    TokenCompleteness::MetadataOnly
                },
                latest_context_tokens: None,
                last_event_kind: None,
                last_event_label: None,
                top_tools: vec![ToolCount {
                    name: "Edit".into(),
                    count: 2,
                }],
                prompt_category: String::new(),
                timeline: vec![],
            })
            .collect();
        TelemetrySnapshot {
            schema_version: 3,
            generated_at: String::new(),
            from_cache: false,
            scan_duration_ms: 0,
            agents: vec![],
            sessions,
            daily_series: vec![],
            hourly_tasks_by_agent: Default::default(),
            prompt_category_counts_by_agent: Default::default(),
            filter_stats: Default::default(),
            min_date: "2026-02-28".into(),
            max_date: "2026-03-01".into(),
        }
    }

    #[test]
    fn session_focus_survives_reordering_duplicate_ids_and_tool_filtering() {
        let snap = fixture();
        let live = LiveTelemetryState::default();
        let mut list = SessionList::default();
        let mut scope: Vec<_> = (0..2000).collect();
        list.select(1, find_session(&snap, "cursor:0").unwrap());
        list.invalidate();
        scope.reverse();
        let (rows, pos) = list.rows(&snap, &scope, &live, "EDIT", Some(State::Idle));
        assert_eq!(rows.len(), 2000);
        assert_eq!(rows[pos].0, 1);
        list.reset();
        assert!(list
            .rows(&snap, &scope, &live, "alpha", Some(State::Running))
            .0
            .is_empty());
    }

    #[test]
    fn same_folder_names_stay_distinct_in_filters_and_reports() {
        let mut snap = fixture();
        snap.sessions.truncate(3);
        for (s, path) in
            snap.sessions
                .iter_mut()
                .zip([r"D:\work\api", r"D:\personal\api", "d:/WORK/api/"])
        {
            s.project = "api".into();
            s.project_path = path.into();
        }
        let f = Filter {
            project: Some("d:/work/api".into()),
            range: Range::All,
            ..Default::default()
        };
        let catalog = PricingCatalog::load_bundled();
        let analysis = f.analyze(&snap, &catalog, snap.max_date.parse().unwrap());
        assert_eq!(analysis.sessions, vec![0, 2]);
        assert_eq!(analysis.projects.len(), 2);
        assert_eq!(f.report_source(&snap).sessions.len(), 2);
        let insights =
            statusboard_scanner::compute_deep_insights(&snap, &catalog, None, None, None);
        assert_eq!(insights.project_comparisons.len(), 2);
        assert_ne!(
            insights.project_comparisons[0].project,
            insights.project_comparisons[1].project
        );
    }

    #[test]
    fn cross_day_model_switch_reconciles_overview_agent_project_and_report() {
        use statusboard_domain::{RequestGroup, SessionActivity};
        let mut snap = fixture();
        snap.sessions.truncate(1);
        let s = &mut snap.sessions[0];
        s.model_id = "gpt-5.4".into();
        s.last_active_at = "2026-03-01T09:00:00+08:00".into();
        s.tasks = 3;
        s.tokens.input = 2_000_000;
        let first = "2026-02-28";
        let last = "2026-03-01";
        for (date, model, tasks) in [(first, "gpt-5", 1), (last, "gpt-5.4", 2)] {
            RequestGroup::record(
                &mut s.usage,
                date.into(),
                model,
                TokenBuckets {
                    input: 1_000_000,
                    ..Default::default()
                },
            );
            s.activity.push(SessionActivity {
                day: date.into(),
                tasks,
                seconds: 300,
            });
        }
        let catalog = PricingCatalog::load_bundled();
        let f = Filter {
            project: Some("alpha".into()),
            range: Range::Today,
            ..Default::default()
        };
        let source = f.report_source(&snap);
        assert_eq!(source.daily_series.len(), 2);
        for (day, cost, tasks) in [(first, 1.25, 1), (last, 2.5, 2)] {
            let a = f.analyze(&snap, &catalog, day.parse().unwrap());
            assert_eq!(a.sessions, vec![0]);
            assert_eq!(a.current.total.tasks, tasks);
            assert_eq!(a.current.total.usd(), Some(cost));
            let r = statusboard_scanner::compute_deep_insights(
                &source,
                &catalog,
                Some(day),
                Some(day),
                None,
            );
            assert_eq!(r.session_count, 1);
            assert_eq!(r.agent_efficiency[0].tasks, tasks);
            assert_eq!(r.agent_efficiency[0].cost_usd, cost);
            assert_eq!(r.project_comparisons[0].total_cost_usd, cost);
            let md = statusboard_scanner::build_markdown_report(
                &source,
                &catalog,
                &r,
                day,
                Some(day),
                Some(day),
                None,
                "en",
                false,
            );
            assert!(md.matches(&format!("\u{24}{cost:.2}")).count() >= 5, "{md}");
        }
    }

    #[test]
    fn aggregate_only_project_records_use_final_day_and_exclude_metadata() {
        let snap = fixture();
        let f = Filter {
            project: Some("alpha".into()),
            range: Range::Today,
            ..Default::default()
        };
        let data = f.analyze(
            &snap,
            &PricingCatalog::load_bundled(),
            snap.max_date.parse().unwrap(),
        );
        assert_eq!(data.current.total.tasks, 200);
        assert_eq!(data.tools, vec![("Edit".into(), 400)]);
        assert_eq!(data.current.total.tokens.total(), 10000);
        assert!(data.current.total.unpriced);
        assert_eq!(data.previous.unwrap().total.tasks, 0);
        let scoped = f.report_source(&snap);
        assert_eq!(scoped.daily_series.len(), 1);
        assert_eq!(scoped.daily_series[0].date, snap.max_date);
        assert_eq!(scoped.sessions.len(), 200);
    }
}
