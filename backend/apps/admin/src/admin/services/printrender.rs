//! Server-side print rendering: HTML → PDF (local Chrome over CDP).
//! The implementation itself sank into `rust_utils::printrender` (browser
//! detection / the no-sandbox decision / process-level reuse / the CDP pump
//! ride with the library); this module keeps the service-face aliases and
//! the [`Renderer`] export so consumer paths stay put.

pub use rust_utils::printrender::{render_pdf, PrintOptions};
// Type-face completeness: the Renderer trait and its default implementation ride the library, letting deployments swap in a companion-container implementation.
#[allow(unused_imports)]
pub use rust_utils::printrender::{ChromeRenderer, Renderer};

#[cfg(test)]
mod tests {
    #[test]
    fn reexports_resolve() {
        // Type-face presence: the trait and the default implementation both exist
        fn assert_renderer<T: rust_utils::printrender::Renderer>() {}
        assert_renderer::<rust_utils::printrender::ChromeRenderer>();
    }
}
