mod bots;
mod duration;
mod edit;
mod keys;
mod location;
mod model;
mod validate;
mod values;

fn cause(err: &crate::config::ConfigError) -> String {
    std::error::Error::source(err)
        .map(ToString::to_string)
        .unwrap_or_default()
}
