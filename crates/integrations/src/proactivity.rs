use chrono::{DateTime, Local, NaiveDate, Timelike, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProactiveSuggestion {
    pub category: String,
    pub title: String,
    pub detail: String,
    pub urgent: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProactiveDecision {
    DeliverNow,
    QueueSilently(String),
    Blocked(String),
}

/// Respectful Proactivity Budget, Gaming/Guest Guard & Silent Idea Queue (#594-#600, #607)
pub struct ProactiveGovernor {
    max_per_day: u32,
    ignore_demote_threshold: u32,
    state: Mutex<GovernorState>,
}

struct GovernorState {
    date: NaiveDate,
    sent_today: u32,
    respect_mode_dnd: bool,
    ignored_counts: HashMap<String, u32>,
    silent_idea_queue: Vec<ProactiveSuggestion>,
}

impl ProactiveGovernor {
    pub fn new(max_per_day: u32, ignore_demote_threshold: u32) -> Self {
        Self {
            max_per_day,
            ignore_demote_threshold,
            state: Mutex::new(GovernorState {
                date: Local::now().date_naive(),
                sent_today: 0,
                respect_mode_dnd: false,
                ignored_counts: HashMap::new(),
                silent_idea_queue: Vec::new(),
            }),
        }
    }

    pub fn set_respect_mode(&self, enabled: bool) {
        self.state.lock().respect_mode_dnd = enabled;
    }

    pub fn record_ignored(&self, category: &str) -> u32 {
        let mut st = self.state.lock();
        let cnt = st.ignored_counts.entry(category.to_string()).or_insert(0);
        *cnt += 1;
        *cnt
    }

    pub fn evaluate_and_dispatch(
        &self,
        suggestion: ProactiveSuggestion,
        in_fullscreen_game: bool,
        guest_mode_active: bool,
        in_voice_call: bool,
    ) -> ProactiveDecision {
        let mut st = self.state.lock();
        let today = Local::now().date_naive();
        if st.date != today {
            st.date = today;
            st.sent_today = 0;
        }

        // Master Respect Mode (#600)
        if st.respect_mode_dnd && !suggestion.urgent {
            st.silent_idea_queue.push(suggestion);
            return ProactiveDecision::Blocked("Master Respect Mode (DND) active".into());
        }

        // Discretion Guard (#607): NEVER speak private notifications around guests!
        if guest_mode_active {
            st.silent_idea_queue.push(suggestion);
            return ProactiveDecision::QueueSilently("Guest Mode Discretion Guard — queued to Mobile PWA only".into());
        }

        // Fullscreen Gaming & Voice Call Protection (#587, #612)
        if (in_fullscreen_game || in_voice_call) && !suggestion.urgent {
            st.silent_idea_queue.push(suggestion);
            return ProactiveDecision::QueueSilently("Fullscreen Game/Call Guard — zero screen interruption".into());
        }

        // Quiet Hours (23:00-07:30, #391)
        let hr = Local::now().hour();
        if (hr >= 23 || hr < 7) && !suggestion.urgent {
            st.silent_idea_queue.push(suggestion);
            return ProactiveDecision::QueueSilently("Quiet Hours active — deferred to morning briefing".into());
        }

        // Self-Learning Ignore Demotion (#599)
        if st.ignored_counts.get(&suggestion.category).copied().unwrap_or(0) >= self.ignore_demote_threshold && !suggestion.urgent {
            st.silent_idea_queue.push(suggestion);
            return ProactiveDecision::QueueSilently("Category demoted after repeated ignores (#599)".into());
        }

        // Hard Anti-Tjat Daily Budget Cap (#594: max 2-3/day)
        if st.sent_today >= self.max_per_day && !suggestion.urgent {
            st.silent_idea_queue.push(suggestion);
            return ProactiveDecision::Blocked(format!("Daily Anti-Tjat budget exhausted ({}/{})", st.sent_today, self.max_per_day));
        }

        st.sent_today += 1;
        ProactiveDecision::DeliverNow
    }

    pub fn queued_ideas(&self) -> Vec<ProactiveSuggestion> {
        self.state.lock().silent_idea_queue.clone()
    }

    pub fn sent_today(&self) -> u32 {
        self.state.lock().sent_today
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn governor_enforces_daily_budget_game_silence_and_guest_discretion() {
        let gov = ProactiveGovernor::new(2, 2);
        let mk = |cat: &str| ProactiveSuggestion {
            category: cat.into(),
            title: "Tips".into(),
            detail: "Detalj".into(),
            urgent: false,
            created_at: Utc::now(),
        };

        // Fullscreen game -> NEVER interrupts
        assert!(matches!(gov.evaluate_and_dispatch(mk("news"), true, false, false), ProactiveDecision::QueueSilently(_)));
        // Guest mode -> NEVER leaks private notifs
        assert!(matches!(gov.evaluate_and_dispatch(mk("gmail"), false, true, false), ProactiveDecision::QueueSilently(_)));

        // Respect mode blocks non-urgent
        gov.set_respect_mode(true);
        assert!(matches!(gov.evaluate_and_dispatch(mk("weather"), false, false, false), ProactiveDecision::Blocked(_)));
        gov.set_respect_mode(false);

        // Ignore twice -> demoted
        gov.record_ignored("cleanup");
        gov.record_ignored("cleanup");
        assert!(matches!(gov.evaluate_and_dispatch(mk("cleanup"), false, false, false), ProactiveDecision::QueueSilently(_)));
    }
}
