//! A Provider whose Endpoints are described otherwise, and which runs their Jobs
//! the same.

use std::sync::Arc;

use studio_core::{
    CancelOutcome, EndpointDescriptor, JobHandle, JobRequest, JobStatus, JobWorkspace, Provider,
    ProviderError, ProviderFuture, ProviderId,
};

struct Edited<F> {
    provider: Arc<dyn Provider>,
    edit: F,
}

/// `provider` with its Endpoints as `edit` changes them.
pub fn edited(
    provider: Arc<dyn Provider>,
    edit: impl Fn(&mut Vec<EndpointDescriptor>) + Send + Sync + 'static,
) -> Arc<dyn Provider> {
    Arc::new(Edited { provider, edit })
}

impl<F: Fn(&mut Vec<EndpointDescriptor>) + Send + Sync> Provider for Edited<F> {
    fn id(&self) -> ProviderId {
        self.provider.id()
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        let mut endpoints = self.provider.endpoints();
        (self.edit)(&mut endpoints);
        endpoints
    }

    fn can_resume(&self) -> bool {
        self.provider.can_resume()
    }

    fn submit<'a>(
        &'a self,
        endpoint: &'a EndpointDescriptor,
        request: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        self.provider.submit(endpoint, request, workspace)
    }

    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        self.provider.poll(job, workspace)
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        self.provider.cancel(job)
    }

    fn forget(&self, job: &JobHandle) {
        self.provider.forget(job);
    }
}
