use fluent_bundle::FluentArgs;
use gpui_kit::SharedString;
use shell::l10n::Catalogue;

const EN_US: &str = include_str!("../locales/en-US/pdf.ftl");

thread_local! {
    /// The shell's strings and the reader's, in one bundle.
    static CATALOGUE: Catalogue = Catalogue::new(&[shell::l10n::EN_US, EN_US]);
}

pub(crate) fn tr(key: &str) -> SharedString {
    CATALOGUE.with(|catalogue| catalogue.translate(key, None))
}

pub(crate) fn tr_args(key: &str, args: &FluentArgs<'_>) -> SharedString {
    CATALOGUE.with(|catalogue| catalogue.translate(key, Some(args)))
}

/// What the engine says of a failure or a signature, with this app's name where
/// it gives its own.
pub(crate) fn engine_message(message: impl std::fmt::Display) -> String {
    message.to_string().replace("PdfCraft", &tr("app-name"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use shell::l10n::{References, defined_keys};

    use super::{CATALOGUE, EN_US};

    #[test]
    fn reader_catalogue_matches_production_references() {
        let defined = defined_keys(EN_US);
        let available = defined
            .union(&defined_keys(shell::l10n::EN_US))
            .cloned()
            .collect();
        References::scan(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &[])
            .check(&defined, &available);
        CATALOGUE.with(|catalogue| assert!(defined.iter().all(|key| catalogue.has(key))));
    }
}
