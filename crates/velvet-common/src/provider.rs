//! Zero-overhead async `MediaProvider` trait using Nightly `impl_trait_in_assoc_type`,
//! plus an optional object-safe [`DynMediaProvider`] adapter for dynamic dispatch.

use std::future::Future;
use std::pin::Pin;

use crate::error::AppResult;
use crate::models::{ProviderConfig, ProviderEntry, ProviderKind, ResolvedMedia};

/// Core trait implemented by all media backends (`Alist`, `Direct`, `Local`, `Bilibili`).
///
/// Uses Nightly `impl_trait_in_assoc_type` so concrete providers and enum-dispatched
/// registries avoid heap-allocating futures on every call.
pub trait MediaProvider: Send + Sync {
    /// Future returned by [`MediaProvider::list_dir`].
    type ListDirFuture<'a>: Future<Output = AppResult<Vec<ProviderEntry>>> + Send + 'a
    where
        Self: 'a;

    /// Future returned by [`MediaProvider::resolve`].
    type ResolveFuture<'a>: Future<Output = AppResult<ResolvedMedia>> + Send + 'a
    where
        Self: 'a;

    /// Returns the provider backend kind.
    fn kind(&self) -> ProviderKind;

    /// Lists files and subdirectories at `path` within the configured provider.
    fn list_dir<'a>(
        &'a self,
        config: &'a ProviderConfig,
        path: &'a str,
    ) -> Self::ListDirFuture<'a>;

    /// Resolves a media target (URL or provider-relative path) into playable stream info.
    fn resolve<'a>(
        &'a self,
        config: &'a ProviderConfig,
        target: &'a str,
    ) -> Self::ResolveFuture<'a>;
}

/// Object-safe wrapper over [`MediaProvider`] for cases where `dyn` dispatch is preferred.
pub trait DynMediaProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;

    fn list_dir_boxed<'a>(
        &'a self,
        config: &'a ProviderConfig,
        path: &'a str,
    ) -> Pin<Box<dyn Future<Output = AppResult<Vec<ProviderEntry>>> + Send + 'a>>;

    fn resolve_boxed<'a>(
        &'a self,
        config: &'a ProviderConfig,
        target: &'a str,
    ) -> Pin<Box<dyn Future<Output = AppResult<ResolvedMedia>> + Send + 'a>>;
}

impl<T: MediaProvider> DynMediaProvider for T {
    fn kind(&self) -> ProviderKind {
        MediaProvider::kind(self)
    }

    fn list_dir_boxed<'a>(
        &'a self,
        config: &'a ProviderConfig,
        path: &'a str,
    ) -> Pin<Box<dyn Future<Output = AppResult<Vec<ProviderEntry>>> + Send + 'a>> {
        Box::pin(MediaProvider::list_dir(self, config, path))
    }

    fn resolve_boxed<'a>(
        &'a self,
        config: &'a ProviderConfig,
        target: &'a str,
    ) -> Pin<Box<dyn Future<Output = AppResult<ResolvedMedia>> + Send + 'a>> {
        Box::pin(MediaProvider::resolve(self, config, target))
    }
}

/// Minimal no-op placeholder provider useful for tests and verifying `impl_trait_in_assoc_type`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullProvider;

impl MediaProvider for NullProvider {
    type ListDirFuture<'a> = impl Future<Output = AppResult<Vec<ProviderEntry>>> + Send + 'a;
    type ResolveFuture<'a> = impl Future<Output = AppResult<ResolvedMedia>> + Send + 'a;

    fn kind(&self) -> ProviderKind {
        ProviderKind::Direct
    }

    fn list_dir<'a>(
        &'a self,
        _config: &'a ProviderConfig,
        _path: &'a str,
    ) -> Self::ListDirFuture<'a> {
        async { Ok(Vec::new()) }
    }

    fn resolve<'a>(
        &'a self,
        _config: &'a ProviderConfig,
        _target: &'a str,
    ) -> Self::ResolveFuture<'a> {
        async {
            Err(crate::AppError::Provider(
                "null provider cannot resolve media".to_string(),
            ))
        }
    }
}
