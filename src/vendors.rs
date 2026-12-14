//! Built-in vendor catalogue.
//!
//! A provider entry is an *instance*: it is created from one of these vendors
//! and stays independent (own id, own key variable, own circuit) even when the
//! same vendor is added several times. Only vendors listed here can be added;
//! supporting a new one is a code change in this file.

use serde::{Deserialize, Serialize};

/// How an account is billed. Subscription plans are preferred over metered
/// accounts; within the metered group selection is random among healthy
/// providers, while subscriptions are ordered by remaining quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    Subscription,
    Metered,
}

impl Billing {
    pub fn as_str(self) -> &'static str {
        match self {
            Billing::Subscription => "subscription",
            Billing::Metered => "metered",
        }
    }
}

pub struct Vendor {
    /// Stable id used by `umsp provider add --vendor` and stored on the entry.
    pub id: &'static str,
    /// Human-readable name.
    pub name: &'static str,
    /// OpenAI-compatible base URL.
    pub base_url: &'static str,
    /// Separate Messages endpoint, when the vendor documents one.
    pub anthropic_base_url: Option<&'static str>,
    /// Separate OpenAI Responses endpoint, when the vendor documents one.
    pub responses_base_url: Option<&'static str>,
    /// Protocols this vendor actually serves.
    pub protocols: &'static [&'static str],
    /// Request/response quirks preset (`opendesign`, `deepseek`, …).
    pub quirks: Option<&'static str>,
    /// `api_key` reads `api_key_env`. `oauth` is one subscription session per
    /// provider id (`umsp login <id>`): Grok uses its device-code grant, ChatGPT
    /// uses Sign in with ChatGPT. The two never share a refresh token.
    pub auth: &'static str,
    /// Official documentation, when known.
    pub docs_url: Option<&'static str>,
}

pub const VENDORS: &[Vendor] = &[
    Vendor {
        id: "open-design",
        name: "OpenDesign",
        base_url: "https://amr-link.open-design.ai/v1",
        anthropic_base_url: None,
        responses_base_url: None,
        protocols: &["chat", "responses", "messages"],
        quirks: Some("opendesign"),
        auth: "api_key",
        docs_url: None,
    },
    Vendor {
        id: "deepseek",
        name: "DeepSeek",
        base_url: "https://api.deepseek.com",
        anthropic_base_url: Some("https://api.deepseek.com/anthropic"),
        responses_base_url: None,
        protocols: &["chat", "responses", "messages"],
        quirks: Some("deepseek"),
        auth: "api_key",
        docs_url: Some("https://api-docs.deepseek.com"),
    },
    Vendor {
        id: "grok",
        name: "Grok",
        base_url: "https://cli-chat-proxy.grok.com/v1",
        anthropic_base_url: None,
        responses_base_url: None,
        protocols: &["responses"],
        quirks: None,
        auth: "oauth",
        docs_url: None,
    },
    Vendor {
        id: "chatgpt",
        name: "ChatGPT",
        base_url: "https://api.openai.com/v1",
        anthropic_base_url: None,
        responses_base_url: None,
        protocols: &["responses"],
        quirks: None,
        auth: "oauth",
        docs_url: Some("https://developers.openai.com/siwc/token-sharing-open-source"),
    },
    Vendor {
        // Pay-as-you-go Platform API key. `chatgpt` above is the subscription
        // grant on the same host: keep them separate so one never inherits the
        // other's auth, headers or quota behaviour.
        id: "openai",
        name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        anthropic_base_url: None,
        responses_base_url: None,
        protocols: &["chat", "responses"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://platform.openai.com/docs/api-reference"),
    },
    Vendor {
        // Native Messages API. The OpenAI-compatible layer on the same host is
        // documented for evaluation only, so Chat/Responses clients are
        // translated instead of being sent to it.
        id: "anthropic",
        name: "Anthropic",
        base_url: "https://api.anthropic.com/v1",
        anthropic_base_url: None,
        responses_base_url: None,
        protocols: &["messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://docs.anthropic.com/en/api/overview"),
    },
    Vendor {
        id: "qwen-token-plan",
        name: "Qwen Token Plan",
        base_url: "https://token-plan.maas.qianwenaiapi.com/compatible-mode/v1",
        anthropic_base_url: Some("https://token-plan.maas.qianwenaiapi.com/apps/anthropic"),
        responses_base_url: None,
        protocols: &["chat", "responses", "messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://help.aliyun.com/zh/model-studio/base-url"),
    },
    Vendor {
        id: "opencode-go",
        name: "OpenCode Go",
        base_url: "https://opencode.ai/inference/go/openai/v1",
        anthropic_base_url: Some("https://opencode.ai/inference/go/anthropic"),
        responses_base_url: None,
        protocols: &["chat", "responses", "messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://opencode.ai/docs/console/go"),
    },
    Vendor {
        id: "command-code",
        name: "Command Code",
        base_url: "https://api.commandcode.ai/provider/v1",
        anthropic_base_url: None,
        responses_base_url: None,
        protocols: &["chat", "responses", "messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://commandcode.ai/docs/provider"),
    },
    Vendor {
        id: "openrouter",
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        anthropic_base_url: Some("https://openrouter.ai/api"),
        responses_base_url: None,
        protocols: &["chat", "responses", "messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://openrouter.ai/docs"),
    },
    Vendor {
        id: "radius",
        name: "Radius",
        // Radius is Pi-native: `POST /v1/messages` speaks `pi-messages`, not
        // OpenAI Chat or Anthropic Messages. `pi` is upstream-only; the
        // gateway translates every client protocol into it.
        base_url: "https://radius.pi.dev/v1",
        anthropic_base_url: None,
        responses_base_url: None,
        protocols: &["pi"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://radius.earendil.com/docs"),
    },
    Vendor {
        id: "kimi-code",
        name: "Kimi Code",
        base_url: "https://api.kimi.com/coding/v1",
        anthropic_base_url: Some("https://api.kimi.com/coding"),
        responses_base_url: None,
        protocols: &["chat", "responses", "messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://www.kimi.com/code/docs/en/"),
    },
    Vendor {
        id: "minimax",
        name: "MiniMax",
        base_url: "https://api.minimax.cn/v1",
        anthropic_base_url: Some("https://api.minimax.cn/anthropic"),
        responses_base_url: None,
        protocols: &["chat", "messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://platform.minimax.cn/docs/m-plan/intro"),
    },
    Vendor {
        id: "stepfun",
        name: "StepFun",
        base_url: "https://api.stepfun.com/step_plan/v1",
        anthropic_base_url: Some("https://api.stepfun.com/step_plan"),
        responses_base_url: None,
        protocols: &["chat", "messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://platform.stepfun.com/docs/zh/step-plan/overview"),
    },
    Vendor {
        id: "mimo",
        name: "Xiaomi MiMo",
        base_url: "https://token-plan-cn.xiaomimimo.com/v1",
        anthropic_base_url: Some("https://token-plan-cn.xiaomimimo.com/anthropic"),
        responses_base_url: None,
        protocols: &["chat", "responses", "messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://mimo.mi.com/docs/zh-CN/tokenplan/Token%20Plan/quick-access"),
    },
    Vendor {
        id: "zhipu",
        name: "Zhipu GLM",
        // Chat and Messages live on different coding-plan bases; Responses is
        // served from the platform's generic /api/v1 prefix.
        base_url: "https://open.bigmodel.cn/api/coding/paas/v4",
        anthropic_base_url: Some("https://open.bigmodel.cn/api/anthropic"),
        responses_base_url: Some("https://open.bigmodel.cn/api/v1"),
        protocols: &["chat", "responses", "messages"],
        quirks: None,
        auth: "api_key",
        docs_url: Some("https://docs.bigmodel.cn/cn/coding-plan/quick-start"),
    },
];

/// Vendors sold as subscription plans. Every catalogue entry must appear in
/// exactly one of `SUBSCRIPTION_VENDORS` / `METERED_VENDORS`; the consistency
/// test below enforces that when a vendor is added.
const SUBSCRIPTION_VENDORS: &[&str] = &[
    "open-design",
    "grok",
    "chatgpt",
    "qwen-token-plan",
    "opencode-go",
    "command-code",
    "radius",
    "kimi-code",
    "minimax",
    "stepfun",
    "mimo",
    "zhipu",
];

/// Vendors billed per call. Custom endpoints also default here.
#[cfg(test)]
const METERED_VENDORS: &[&str] = &["deepseek", "openrouter", "openai", "anthropic"];

/// Billing class for a catalogue vendor. Unknown ids (including the `custom`
/// pseudo-vendor) default to metered.
pub fn billing(id: &str) -> Billing {
    if SUBSCRIPTION_VENDORS.contains(&id) {
        Billing::Subscription
    } else {
        Billing::Metered
    }
}

/// Vendor id stored on an instance whose endpoint is not from this catalogue
/// (`umsp provider add --base-url`). The instance's own `base_url`, protocols,
/// and quirks apply; only `auth = "api_key"` is allowed.
pub const CUSTOM: &str = "custom";

pub fn find(id: &str) -> Option<&'static Vendor> {
    VENDORS.iter().find(|vendor| vendor.id == id)
}

pub fn ids() -> Vec<&'static str> {
    VENDORS.iter().map(|vendor| vendor.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_are_exact() {
        assert_eq!(find("deepseek").map(|v| v.id), Some("deepseek"));
        assert!(find("DeepSeek").is_none(), "ids are case-sensitive");
        assert!(find("openrouter").is_some());
    }

    #[test]
    fn catalogue_is_consistent() {
        for vendor in VENDORS {
            assert!(!vendor.id.is_empty());
            assert!(vendor.base_url.starts_with("https://"));
            assert!(!vendor.protocols.is_empty());
            for protocol in vendor.protocols {
                assert!(crate::config::UPSTREAM_PROTOCOLS.contains(protocol));
            }
            if let Some(quirks) = vendor.quirks {
                assert!(["opendesign", "deepseek"].contains(&quirks));
            }
            assert!(["api_key", "oauth"].contains(&vendor.auth));
        }
    }

    #[test]
    fn every_vendor_has_exactly_one_billing_class() {
        let mut classified: Vec<&str> = SUBSCRIPTION_VENDORS
            .iter()
            .chain(METERED_VENDORS)
            .copied()
            .collect();
        classified.sort_unstable();
        let mut catalogue: Vec<&str> = VENDORS.iter().map(|vendor| vendor.id).collect();
        catalogue.sort_unstable();
        assert_eq!(classified, catalogue, "classify every catalogue vendor");
        assert_eq!(
            SUBSCRIPTION_VENDORS.len() + METERED_VENDORS.len(),
            catalogue.len(),
            "a vendor must not appear in both billing lists"
        );
    }

    #[test]
    fn billing_lookup_defaults_custom_endpoints_to_metered() {
        assert_eq!(billing("open-design"), Billing::Subscription);
        assert_eq!(billing("grok"), Billing::Subscription);
        assert_eq!(billing("qwen-token-plan"), Billing::Subscription);
        assert_eq!(billing("deepseek"), Billing::Metered);
        assert_eq!(billing("openrouter"), Billing::Metered);
        assert_eq!(billing("openai"), Billing::Metered);
        assert_eq!(billing("anthropic"), Billing::Metered);
        assert_eq!(billing(CUSTOM), Billing::Metered);
        assert_eq!(billing("not-a-vendor"), Billing::Metered);
    }

    #[test]
    fn openai_and_anthropic_are_direct_api_vendors() {
        let openai = find("openai").expect("catalog entry");
        assert_eq!(openai.base_url, "https://api.openai.com/v1");
        assert!(openai.anthropic_base_url.is_none());
        assert!(openai.responses_base_url.is_none());
        assert_eq!(openai.protocols, &["chat", "responses"]);
        assert!(openai.quirks.is_none());
        assert_eq!(openai.auth, "api_key");
        assert_ne!(
            openai.auth,
            find("chatgpt").expect("catalog entry").auth,
            "the Platform API key and the ChatGPT plan grant stay separate vendors"
        );

        let anthropic = find("anthropic").expect("catalog entry");
        assert_eq!(anthropic.base_url, "https://api.anthropic.com/v1");
        assert!(anthropic.anthropic_base_url.is_none());
        assert!(anthropic.responses_base_url.is_none());
        assert_eq!(
            anthropic.protocols,
            &["messages"],
            "Chat/Responses clients are translated instead of using Anthropic's eval-only OpenAI layer"
        );
        assert!(anthropic.quirks.is_none());
        assert_eq!(anthropic.auth, "api_key");
    }

    #[test]
    fn qwen_token_plan_uses_the_console_host_not_payg() {
        let vendor = find("qwen-token-plan").expect("catalog entry");
        assert_eq!(
            vendor.base_url,
            "https://token-plan.maas.qianwenaiapi.com/compatible-mode/v1"
        );
        assert_eq!(
            vendor.anthropic_base_url,
            Some("https://token-plan.maas.qianwenaiapi.com/apps/anthropic")
        );
        assert_eq!(vendor.protocols, &["chat", "responses", "messages"]);
        assert!(vendor.quirks.is_none());
        assert_eq!(vendor.auth, "api_key");
    }

    #[test]
    fn openrouter_serves_all_three_protocols() {
        let vendor = find("openrouter").expect("catalog entry");
        assert_eq!(vendor.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(
            vendor.anthropic_base_url,
            Some("https://openrouter.ai/api"),
            "Messages is /api/v1/messages, not /api/v1/v1/messages"
        );
        assert_eq!(vendor.protocols, &["chat", "responses", "messages"]);
        assert!(vendor.quirks.is_none());
        assert_eq!(vendor.auth, "api_key");
    }

    #[test]
    fn opencode_go_uses_the_subscription_host_not_payg() {
        let vendor = find("opencode-go").expect("catalog entry");
        assert_eq!(
            vendor.base_url,
            "https://opencode.ai/inference/go/openai/v1"
        );
        assert_eq!(
            vendor.anthropic_base_url,
            Some("https://opencode.ai/inference/go/anthropic")
        );
        assert_eq!(vendor.protocols, &["chat", "responses", "messages"]);
        assert_eq!(vendor.auth, "api_key");
    }

    #[test]
    fn command_code_uses_the_provider_api() {
        let vendor = find("command-code").expect("catalog entry");
        assert_eq!(vendor.base_url, "https://api.commandcode.ai/provider/v1");
        assert!(vendor.anthropic_base_url.is_none());
        assert_eq!(vendor.protocols, &["chat", "responses", "messages"]);
        assert_eq!(vendor.auth, "api_key");
    }

    #[test]
    fn coding_plan_vendors_use_their_console_hosts() {
        let kimi = find("kimi-code").expect("catalog entry");
        assert_eq!(kimi.base_url, "https://api.kimi.com/coding/v1");
        assert_eq!(kimi.anthropic_base_url, Some("https://api.kimi.com/coding"));
        assert_eq!(kimi.protocols, &["chat", "responses", "messages"]);

        let minimax = find("minimax").expect("catalog entry");
        assert_eq!(minimax.base_url, "https://api.minimax.cn/v1");
        assert_eq!(
            minimax.anthropic_base_url,
            Some("https://api.minimax.cn/anthropic")
        );
        assert_eq!(minimax.protocols, &["chat", "messages"]);

        let stepfun = find("stepfun").expect("catalog entry");
        assert_eq!(stepfun.base_url, "https://api.stepfun.com/step_plan/v1");
        assert_eq!(
            stepfun.anthropic_base_url,
            Some("https://api.stepfun.com/step_plan")
        );
        assert_eq!(stepfun.protocols, &["chat", "messages"]);

        let mimo = find("mimo").expect("catalog entry");
        assert_eq!(mimo.base_url, "https://token-plan-cn.xiaomimimo.com/v1");
        assert_eq!(
            mimo.anthropic_base_url,
            Some("https://token-plan-cn.xiaomimimo.com/anthropic")
        );
        assert_eq!(mimo.protocols, &["chat", "responses", "messages"]);

        let zhipu = find("zhipu").expect("catalog entry");
        assert_eq!(
            zhipu.base_url,
            "https://open.bigmodel.cn/api/coding/paas/v4"
        );
        assert_eq!(
            zhipu.anthropic_base_url,
            Some("https://open.bigmodel.cn/api/anthropic")
        );
        assert_eq!(
            zhipu.responses_base_url,
            Some("https://open.bigmodel.cn/api/v1")
        );
        assert_eq!(zhipu.protocols, &["chat", "responses", "messages"]);
    }
}
