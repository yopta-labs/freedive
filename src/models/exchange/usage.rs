//! A binding shares one account across all roles. Only capped, billable
//! HTTP requests need to wait for the previous attempt's final usage.
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::{Mutex, MutexGuard};

pub use crate::models::catalog::{SessionMeter, SpendReservation};
use crate::models::{
    CapabilityRole, ModelError, ResolvedRoute, Tariff,
    brain::{Usage, UsageMeter, anthropic, ollama},
};

#[derive(Clone, Default)]
pub(in crate::models) struct Billing(Option<Arc<Account>>);

#[derive(Clone)]
struct Account {
    route: ResolvedRoute,
    meter: SessionMeter,
    pending: Arc<Mutex<()>>,
}

pub(super) fn router_cost_microrub(report: &Value) -> Option<u64> {
    let cost = &report["cost"];
    let rub = cost
        .as_f64()
        .or_else(|| cost.as_str()?.parse::<f64>().ok())?;
    (0.0..u64::MAX as f64 / 1e6)
        .contains(&rub)
        .then(|| (rub * 1e6).round() as u64)
}

impl Billing {
    pub(in crate::models) fn new(
        route: &ResolvedRoute,
        meter: &SessionMeter,
        pending: &Arc<Mutex<()>>,
    ) -> Self {
        Self(Some(Arc::new(Account {
            route: route.clone(),
            meter: meter.clone(),
            pending: pending.clone(),
        })))
    }

    pub(in crate::models) fn route(&self) -> Option<&ResolvedRoute> {
        self.0.as_ref().map(|a| &a.route)
    }

    // An aggregate connection can serve several roles on the same account.
    pub(in crate::models) fn for_role(&self, role: CapabilityRole) -> Self {
        let mut billing = self.clone();
        if let Some(account) = &mut billing.0
            && account.route.role != role
        {
            Arc::make_mut(account).route.role = role;
        }
        billing
    }

    pub(in crate::models) fn reserve(&self) -> Result<(), ModelError> {
        if let Some(a) = &self.0 {
            a.meter.reserve(&a.route)?;
        }
        Ok(())
    }

    pub(in crate::models) async fn reserve_http(
        &self,
    ) -> Result<Option<MutexGuard<'_, ()>>, ModelError> {
        let guard = match &self.0 {
            Some(a)
                if a.meter.limit().is_some()
                    && matches!(
                        a.route.tariff,
                        Some(Tariff::Flat { .. } | Tariff::Modality { .. })
                    ) =>
            {
                Some(a.pending.lock().await)
            }
            _ => None,
        };
        self.reserve()?;
        Ok(guard)
    }

    pub(in crate::models) fn settle(&self, usage: &Usage) {
        if let Some(a) = &self.0 {
            a.meter.settle(&a.route, usage);
        }
    }

    pub(in crate::models) fn settle_usage(&self, report: &Value) {
        if let Some(account) = &self.0 {
            // Сумма из ответа RouterAI не участвует в проверке долларового лимита.
            if account.route.endpoint.0.trim_end_matches('/') == "https://routerai.ru/api/v1"
                && let Some(microrub) = router_cost_microrub(report)
            {
                account.meter.record_router_cost(microrub);
            }
            let usage = UsageMeter::default();
            usage.record(report);
            self.settle(&usage.snapshot());
        }
    }

    pub(in crate::models) fn gateway_usage(&self, meter: Option<&UsageMeter>, value: &Value) {
        let batch = value
            .as_array()
            .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
        for event in batch {
            if let Some(report) = event.get("usage").filter(|v| v.is_object()) {
                if let Some(meter) = meter {
                    meter.record(report);
                }
                self.settle_usage(report);
            }
        }
    }

    pub(in crate::models) fn settle_json(&self, response: &Value) {
        if let Some(metadata) = response.get("usageMetadata") {
            self.settle_usage(&gemini_usage(metadata));
        } else if response.get("eval_count").is_some() {
            self.settle_usage(&ollama::usage(response));
        } else if let Some(report) = response.get("usage").filter(|v| v.is_object()) {
            if report.get("cache_read_input_tokens").is_some()
                || report.get("cache_creation_input_tokens").is_some()
            {
                let mut report = report.clone();
                anthropic::usage(&mut report);
                self.settle_usage(&report);
            } else {
                self.settle_usage(report);
            }
        }
    }
}

pub(in crate::models) fn gemini_usage(usage: &Value) -> Value {
    let details = |items: &Value| {
        let mut counts = json!({});
        for item in items.as_array().into_iter().flatten() {
            let key = match item["modality"].as_str() {
                Some("TEXT") => "text_tokens",
                Some("AUDIO") => "audio_tokens",
                Some("IMAGE" | "VIDEO") => "image_tokens",
                _ => continue,
            };
            counts[key] = json!(
                counts[key]
                    .as_u64()
                    .unwrap_or_default()
                    .saturating_add(item["tokenCount"].as_u64().unwrap_or_default())
            );
        }
        counts
    };
    let mut input = details(&usage["promptTokensDetails"]);
    input["cached_tokens"] = usage["cachedContentTokenCount"].clone();
    input["cached_tokens_details"] = details(&usage["cacheTokensDetails"]);
    let output = usage["responseTokenCount"].as_u64().unwrap_or_else(|| {
        usage["candidatesTokenCount"]
            .as_u64()
            .unwrap_or_default()
            .saturating_add(usage["thoughtsTokenCount"].as_u64().unwrap_or_default())
    });
    json!({"input_tokens":usage["promptTokenCount"], "input_tokens_details":input,
        "output_tokens":output,
        "output_tokens_details":details(usage.get("responseTokensDetails").unwrap_or(&usage["candidatesTokensDetails"]))})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::ProviderConfig, models::Catalog};

    #[test]
    fn router_reports_combine_speech_and_chat_without_changing_the_usd_budget() {
        let meter = SessionMeter::new(None);
        let (sender, totals) = std::sync::mpsc::channel();
        meter.set_router_spend_sink(move |microrub| sender.send(microrub).unwrap());
        let pending = Arc::new(Mutex::new(()));
        let bind = |url: &str| {
            let provider = ProviderConfig {
                kind: "openai-compat".into(),
                endpoint: Some(url.into()),
                model: Some("openai/gpt-6.1-terra".into()),
                ..Default::default()
            };
            let route = Catalog::builtin()
                .resolve_provider("router", &provider, CapabilityRole::Brain)
                .unwrap();
            Billing::new(&route, &meter, &pending)
        };
        bind("https://example.invalid/api/v1").settle_usage(&json!({"cost":10}));
        let chat = bind("https://routerai.ru/api/v1");
        for invalid in [
            json!({}),
            json!({"cost":-1}),
            json!({"cost":"NaN"}),
            json!({"cost":"inf"}),
        ] {
            chat.settle_usage(&invalid);
        }
        assert_eq!(meter.reported_router_microrub(), None);
        assert!(totals.try_recv().is_err());
        let speech = chat.for_role(CapabilityRole::Speech);
        speech.settle_usage(&json!({"cost":0.0141816181}));
        assert_eq!(totals.try_recv().unwrap(), 14182);
        chat.settle_usage(&json!({"cost":"0.3421307"}));
        assert_eq!(totals.try_recv().unwrap(), 356313);
        assert!(totals.try_recv().is_err());
        assert_eq!(meter.reported_router_microrub(), Some(356313));
        assert_eq!(meter.known_micro_usd(), 0);
        assert!(meter.has_unknown());
        assert_eq!(SessionMeter::new(None).reported_router_microrub(), None);
    }
}
