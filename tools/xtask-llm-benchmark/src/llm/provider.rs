use anyhow::{Context, Result};
use async_trait::async_trait;
use std::collections::HashMap;

use crate::llm::clients::{
    AnthropicClient, DeepSeekClient, GoogleGeminiClient, LlmClient, MetaLlamaClient, OpenAiClient, OpenRouterClient,
    XaiGrokClient,
};
use crate::llm::model_routes::ModelRoute;
use crate::llm::prompt::BuiltPrompt;
use crate::llm::types::{LlmOutput, ReasoningEffort, Vendor};

#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn preflight_route(&self, route: &ModelRoute, search_enabled: bool) -> Result<()>;
    async fn generate(&self, route: &ModelRoute, prompt: &BuiltPrompt) -> Result<LlmOutput>;
    /// The endpoint, model and reasoning effort a call for this route uses.
    fn call_id(&self, route: &ModelRoute, search_enabled: bool) -> Result<String>;
}

pub struct RouterProvider {
    clients: HashMap<Vendor, Box<dyn LlmClient>>,
    pub force: Option<Vendor>,
    reasoning: ReasoningEffort,
}

impl RouterProvider {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        openai: Option<OpenAiClient>,
        anthropic: Option<AnthropicClient>,
        google: Option<GoogleGeminiClient>,
        xai: Option<XaiGrokClient>,
        deepseek: Option<DeepSeekClient>,
        meta: Option<MetaLlamaClient>,
        openrouter: Option<OpenRouterClient>,
        force: Option<Vendor>,
        reasoning: ReasoningEffort,
    ) -> Self {
        let mut clients: HashMap<Vendor, Box<dyn LlmClient>> = HashMap::new();

        if let Some(client) = openai {
            clients.insert(Vendor::OpenAi, Box::new(client));
        }
        if let Some(client) = anthropic {
            clients.insert(Vendor::Anthropic, Box::new(client));
        }
        if let Some(client) = google {
            clients.insert(Vendor::Google, Box::new(client));
        }
        if let Some(client) = xai {
            clients.insert(Vendor::Xai, Box::new(client));
        }
        if let Some(client) = deepseek {
            clients.insert(Vendor::DeepSeek, Box::new(client));
        }
        if let Some(client) = meta {
            clients.insert(Vendor::Meta, Box::new(client));
        }
        if let Some(client) = openrouter {
            clients.insert(Vendor::OpenRouter, Box::new(client));
        }

        Self {
            clients,
            force,
            reasoning,
        }
    }
}

struct ResolvedClient<'a> {
    client: &'a dyn LlmClient,
    endpoint: Vendor,
    model: String,
    fallback_from: Option<&'static str>,
    search_enabled: bool,
}

#[async_trait]
impl LlmProvider for RouterProvider {
    async fn preflight_route(&self, route: &ModelRoute, search_enabled: bool) -> Result<()> {
        let resolved = self.resolve_client(route, search_enabled)?;
        let status = resolved.client.preflight(&resolved.model).await.with_context(|| {
            format!(
                "{} credit preflight failed for model '{}'",
                resolved.endpoint.display_name(),
                resolved.model
            )
        })?;

        eprintln!(
            "[preflight] {} -> {} '{}' OK ({})",
            route.display_name,
            resolved.endpoint.display_name(),
            resolved.model,
            status.summary()
        );
        Ok(())
    }

    async fn generate(&self, route: &ModelRoute, prompt: &BuiltPrompt) -> Result<LlmOutput> {
        let resolved = self.resolve_client(route, prompt.search_enabled)?;

        if resolved.search_enabled {
            eprintln!(
                "[search] {} -> OpenRouter :online model '{}'",
                route.display_name, resolved.model
            );
        } else if let Some(vendor_name) = resolved.fallback_from {
            eprintln!(
                "[openrouter] {} client not configured, falling back to OpenRouter for model '{}'",
                vendor_name, resolved.model
            );
        }

        resolved.client.generate(&resolved.model, prompt, self.reasoning).await
    }

    fn call_id(&self, route: &ModelRoute, search_enabled: bool) -> Result<String> {
        let resolved = self.resolve_client(route, search_enabled)?;
        let reasoning = serde_json::to_string(&self.reasoning)?;
        Ok(format!("{} {} {reasoning}", resolved.endpoint.slug(), resolved.model))
    }
}

impl RouterProvider {
    fn resolve_client<'a>(&'a self, route: &ModelRoute, search_enabled: bool) -> Result<ResolvedClient<'a>> {
        if search_enabled {
            let base_model = route.model_id();
            return self.resolve_openrouter(format!("{base_model}:online"), None, true);
        }

        let vendor = self.force.unwrap_or(route.vendor);

        if vendor == Vendor::OpenRouter {
            let model = route.openrouter_model.as_deref().unwrap_or(&route.api_model);
            return self.resolve_openrouter(model.to_string(), None, false);
        }

        let direct = self.clients.get(&vendor).map(|client| client.as_ref());
        self.resolve_direct_or_openrouter(direct, route, vendor)
    }

    fn resolve_direct_or_openrouter<'a>(
        &'a self,
        direct: Option<&'a dyn LlmClient>,
        route: &ModelRoute,
        vendor: Vendor,
    ) -> Result<ResolvedClient<'a>> {
        if let Some(client) = direct {
            return Ok(ResolvedClient {
                client,
                endpoint: vendor,
                model: route.api_model.clone(),
                fallback_from: None,
                search_enabled: false,
            });
        }

        let model = route.model_id();
        self.resolve_openrouter(model, Some(vendor.display_name()), false)
    }

    fn resolve_openrouter<'a>(
        &'a self,
        model: String,
        fallback_from: Option<&'static str>,
        search_enabled: bool,
    ) -> Result<ResolvedClient<'a>> {
        let client = self
            .clients
            .get(&Vendor::OpenRouter)
            .map(|client| client.as_ref())
            .context("OpenRouter client not configured (set OPENROUTER_API_KEY)")?;

        Ok(ResolvedClient {
            client,
            endpoint: Vendor::OpenRouter,
            model,
            fallback_from,
            search_enabled,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::clients::http::HttpClient;

    #[test]
    fn call_id_changes_with_the_model_and_reasoning_effort() {
        let call_id = |openrouter_model: &str, reasoning| {
            let client = OpenRouterClient::new(HttpClient::new().unwrap(), "key".to_string());
            let provider = RouterProvider::new(
                None,
                None,
                None,
                None,
                None,
                None,
                Some(client),
                Some(Vendor::OpenRouter),
                reasoning,
            );
            let route = ModelRoute::new("M", Vendor::OpenAi, "m", Some(openrouter_model));
            provider.call_id(&route, false).unwrap()
        };
        let base = call_id("openai/m", ReasoningEffort::Medium);
        assert_eq!(base, r#"openrouter openai/m "medium""#);
        assert_ne!(base, call_id("openai/m", ReasoningEffort::High));
        assert_ne!(base, call_id("openai/m-2", ReasoningEffort::Medium));
    }
}
