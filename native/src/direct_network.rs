use std::ffi::OsStr;
use ureq::{
    config::{Config, ConfigBuilder},
    unversioned::{
        resolver::{ResolvedSocketAddrs, Resolver},
        transport::{DefaultConnector, NextTimeout},
    },
    Agent, Error,
};

#[cfg(windows)]
mod transport;
#[cfg(windows)]
mod windows;

type Builder = ConfigBuilder<ureq::typestate::AgentScope>;

pub(crate) fn agent(builder: Builder) -> Agent {
    with_interface(
        builder,
        std::env::var_os("GOYMUSIC_DIRECT_IFINDEX").as_deref(),
    )
}

fn with_interface(builder: Builder, value: Option<&OsStr>) -> Agent {
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return builder.build().into();
    };
    let config = builder.proxy(None).build();
    #[cfg(windows)]
    if let Some(index) = value.to_str().and_then(windows::interface) {
        return windows::agent(config, index);
    }
    #[cfg(not(windows))]
    let _ = value;
    // При ошибке привязки не отправляем запрос по системному маршруту.
    Agent::with_parts(config, DefaultConnector::default(), InvalidInterface)
}

#[derive(Debug)]
struct InvalidInterface;

impl Resolver for InvalidInterface {
    fn resolve(
        &self,
        _: &ureq::http::Uri,
        _: &Config,
        _: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, Error> {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Invalid or unsupported network interface",
        )
        .into())
    }
}

#[cfg(test)]
mod tests;
