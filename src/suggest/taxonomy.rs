//! What a suggest run looks for and how it labels a candidate.

use serde::{Deserialize, Serialize};

/// A convention needs this many cited locations that follow it.
pub const MIN_FOLLOWS: usize = 2;

/// What a run looks for: written guidance, design conventions in the code, or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Focus {
    #[default]
    All,
    Guidance,
    Architecture,
}

impl Focus {
    pub fn as_str(self) -> &'static str {
        match self {
            Focus::All => "all",
            Focus::Guidance => "guidance",
            Focus::Architecture => "architecture",
        }
    }

    pub fn guidance(self) -> bool {
        self != Focus::Architecture
    }

    pub fn architecture(self) -> bool {
        self != Focus::Guidance
    }

    /// The candidate kinds the schema allows.
    pub fn kinds(self) -> &'static [&'static str] {
        match self {
            Focus::All => &["guidance", "convention"],
            Focus::Guidance => &["guidance"],
            Focus::Architecture => &["convention"],
        }
    }

    pub fn allows(self, kind: Kind) -> bool {
        match kind {
            Kind::Guidance => self.guidance(),
            Kind::Convention => self.architecture(),
        }
    }
}

/// Where a candidate comes from: written guidance or a convention the code follows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Guidance,
    Convention,
}

/// The area a rule guards, after the Kody Rules library buckets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    CodeOrganization,
    ModuleBoundaries,
    DomainModel,
    DependencyInjection,
    ConfigEnvironment,
    ErrorHandling,
    ObservabilityLogging,
    TestingQuality,
    ApiConventions,
    SecurityHardening,
    PerformanceEfficiency,
    ConcurrencySafety,
    DependencySupplyChain,
    CiCdBuildHygiene,
    DocsAdrs,
    StyleConventions,
    AgentWorkflow,
    #[default]
    Other,
}

/// Every category's name, in the order the prompt and schema list them.
pub const CATEGORIES: &[&str] = &[
    "code-organization",
    "module-boundaries",
    "domain-model",
    "dependency-injection",
    "config-environment",
    "error-handling",
    "observability-logging",
    "testing-quality",
    "api-conventions",
    "security-hardening",
    "performance-efficiency",
    "concurrency-safety",
    "dependency-supply-chain",
    "ci-cd-build-hygiene",
    "docs-adrs",
    "style-conventions",
    "agent-workflow",
    "other",
];

impl Category {
    pub fn as_str(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_category_is_listed_by_its_name() {
        for name in CATEGORIES {
            let category: Category = serde_json::from_value((*name).into()).unwrap();
            assert_eq!(&category.as_str(), name);
        }
    }
}
