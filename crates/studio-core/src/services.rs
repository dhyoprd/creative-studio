//! What the composition root injects into the engine (ADR-0018).

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::asset::Readers;
use crate::export::{ExportControl, ExportError, ExportPlan, Exported, SessionHost};
use crate::frames::{FrameError, FrameOptions, FramePublisher, FrameSubscriptionHost};
use crate::machine::Machine;
use crate::media::{
    Frame, FrameRequest, FrameStream, MediaError, MediaReader, MediaSink, MediaSpec, MediaWriter,
    ThreeDReader, VideoEncoding,
};
use crate::node_types::NodeRegistry;
use crate::playback::{
    ListeningVolume, PlaybackError, PlaybackObserver, PlaybackPlan, PlaybackSession,
};
use crate::preview::{FrameStreamId, PreviewSink};
use crate::providers::{ProviderFuture, ProviderId, ProviderRegistry};
use crate::run::Workers;
use crate::secrets::{KeyCheck, KeyChecker, KeySource, ProviderKey, SecretError, SecretStore};
use crate::simple_shape::SimpleShape;
use crate::time::Rational;
use crate::weights::ConsentGap;
use crate::weights::{ModelStatus, WeightError, WeightManifest, WeightStore, WeightWatch};

/// The engine's injected dependencies, built only by `studio-app`, whose
/// binary and test composition root share one builder. Later M1 tickets add
/// the other core-trait implementations here.
#[derive(Clone)]
pub struct Services {
    /// The per-user Node output cache, shared across projects and safe to
    /// delete at any time (ADR-0007).
    pub cache_dir: PathBuf,
    /// The file that remembers which Endpoints the user lets receive their
    /// media, in every project. It need not exist. Without it, or with one
    /// that can't be read, they are asked again.
    pub consents_file: PathBuf,
    /// The file that remembers how many Jobs the user lets each Provider run
    /// at once. It need not exist. Without it, or with one that can't be
    /// read, each runs as many as it allows its smallest account.
    pub job_limits_file: PathBuf,
    /// Every registered Node type. Compile reads this immutable snapshot.
    pub node_types: Arc<NodeRegistry>,
    /// Every Provider and its Endpoints, for Routing and Jobs (ADR-0004).
    pub providers: Arc<ProviderRegistry>,
    /// Probes and decodes media: `studio-media`'s reader (ADR-0015).
    pub media_reader: Arc<dyn MediaReader>,
    /// Says what 3D media is: `studio-3d`'s reader (ADR-0025).
    pub three_d_reader: Arc<dyn ThreeDReader>,
    /// The `.glb` of each shape that ships with the app: `studio-3d`'s. They
    /// are data, and no seam that another implementation could fill.
    pub simple_shapes: fn(SimpleShape) -> &'static [u8],
    /// Encodes media: `studio-media`'s writer (ADR-0015).
    pub media_writer: Arc<dyn MediaWriter>,
    /// Renders Exports, which span engines: `studio-app`'s (ADR-0018).
    pub session_host: Arc<dyn SessionHost>,
    /// Where preview Frames go: `studio-render`'s (ADR-0011).
    pub previews: Arc<dyn PreviewSink>,
    /// Starts encoding newly presented preview Frames into subscriptions:
    /// `studio-app`'s (ADR-0011).
    pub frame_streams: Arc<dyn FrameSubscriptionHost>,
    /// Keeps the user's Provider Keys: `studio-app`'s, one for each platform
    /// (ADR-0034). The engine can't read a key through it.
    pub secrets: Arc<dyn SecretStore>,
    /// Asks Providers whether they accept the user's keys: `studio-ml`'s.
    pub key_checker: Arc<dyn KeyChecker>,
    /// Downloads and keeps the weights of local Models: `studio-ml`'s
    /// (ADR-0023).
    pub weights: Arc<dyn WeightStore>,
    /// How many threads execute Nodes, and wait on Jobs, in Runs.
    pub workers: Workers,
    /// What local Endpoints can run on.
    pub machine: Machine,
}

impl Services {
    /// Services with no Node types, no Providers, a reader and writer that
    /// support no media, a host that renders nothing, a store that keeps no
    /// key and no local Model, for tests of the engine's own rules.
    pub fn bare(cache_dir: PathBuf) -> Services {
        Services {
            consents_file: cache_dir.join("consents.json"),
            job_limits_file: cache_dir.join("job-limits.json"),
            cache_dir,
            node_types: Arc::default(),
            providers: Arc::default(),
            media_reader: Arc::new(NoMedia),
            three_d_reader: Arc::new(NoMedia),
            simple_shapes: |_| &[],
            media_writer: Arc::new(NoMedia),
            session_host: Arc::new(NoMedia),
            previews: Arc::new(NoMedia),
            frame_streams: Arc::new(NoFrames),
            secrets: Arc::new(NoSecrets),
            key_checker: Arc::new(NoSecrets),
            weights: Arc::new(NoWeights),
            workers: Workers::default(),
            machine: Machine::default(),
        }
    }

    pub(crate) fn readers(&self) -> Readers {
        Readers {
            media: self.media_reader.clone(),
            three_d: self.three_d_reader.clone(),
            simple_shapes: self.simple_shapes,
        }
    }
}

impl fmt::Debug for Services {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Services")
            .field("cache_dir", &self.cache_dir)
            .field("consents_file", &self.consents_file)
            .field("job_limits_file", &self.job_limits_file)
            .field("node_types", &self.node_types)
            .field("providers", &self.providers)
            .field("workers", &self.workers)
            .field("machine", &self.machine)
            .finish_non_exhaustive()
    }
}

/// The reader, writer and host of [`Services::bare`]: every file is
/// unsupported.
pub(crate) struct NoMedia;

impl MediaReader for NoMedia {
    fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
        Err(MediaError::Unsupported {
            reason: "this engine was built without a media reader".to_owned(),
        })
    }

    fn open(&self, file: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        Err(self.probe(file).unwrap_err())
    }
}

impl ThreeDReader for NoMedia {
    fn inspect(&self, _: &Path) -> Result<Option<MediaSpec>, MediaError> {
        Ok(None)
    }

    fn packed(&self, _: &Path) -> Result<Option<Vec<u8>>, MediaError> {
        Ok(None)
    }
}

impl MediaWriter for NoMedia {
    fn create(&self, _: &Path, _: &VideoEncoding) -> Result<Box<dyn MediaSink>, MediaError> {
        Err(MediaError::InvalidRequest {
            reason: "this engine was built without a media writer".to_owned(),
        })
    }

    fn create_timed(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        _: Rational,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        self.create(file, encoding)
    }

    fn write_still(&self, _: &Path, _: &Frame) -> Result<(), MediaError> {
        Err(MediaError::InvalidRequest {
            reason: "this engine was built without a media writer".to_owned(),
        })
    }
}

impl SessionHost for NoMedia {
    fn export(&self, _: &ExportPlan, _: &mut dyn ExportControl) -> Result<Exported, ExportError> {
        Err(ExportError::Failed {
            reason: "this engine was built without a session host".to_owned(),
        })
    }

    fn start_playback(
        &self,
        _: PlaybackPlan,
        _: Arc<dyn PlaybackObserver>,
    ) -> Result<Arc<dyn PlaybackSession>, PlaybackError> {
        Err(PlaybackError::Failed {
            reason: "this engine was built without a session host".to_owned(),
        })
    }

    fn set_listening_volume(&self, _: ListeningVolume) {}
}

impl PreviewSink for NoMedia {
    fn open_stream(&self) -> FrameStreamId {
        FrameStreamId(0)
    }

    fn push(&self, _: FrameStreamId, _: &Frame) {}
}

/// The frame subscription host of [`Services::bare`]: every subscription is
/// refused.
struct NoFrames;

impl FrameSubscriptionHost for NoFrames {
    fn subscribe(
        &self,
        _: FrameStreamId,
        _: FrameOptions,
        _: FramePublisher,
    ) -> Result<(), FrameError> {
        Err(FrameError::Failed {
            reason: "this engine was built without frame subscriptions".to_owned(),
        })
    }
}

/// The secret store and key checker of [`Services::bare`]: neither can be
/// used.
struct NoSecrets;

impl NoSecrets {
    fn unavailable<T>() -> Result<T, SecretError> {
        Err(SecretError::Unavailable {
            reason: "this engine was built without a secret store".to_owned(),
        })
    }
}

impl SecretStore for NoSecrets {
    fn set(&self, _: &ProviderId, _: &ProviderKey) -> Result<(), SecretError> {
        Self::unavailable()
    }

    fn clear(&self, _: &ProviderId) -> Result<(), SecretError> {
        Self::unavailable()
    }

    fn has(&self, _: &ProviderId) -> Result<Option<KeySource>, SecretError> {
        Self::unavailable()
    }
}

impl KeyChecker for NoSecrets {
    fn check<'a>(
        &'a self,
        _: &'a ProviderId,
    ) -> ProviderFuture<'a, Result<Option<KeyCheck>, SecretError>> {
        Box::pin(async { Self::unavailable() })
    }
}

/// The weight store of [`Services::bare`]: its catalog is empty, so nobody
/// has a manifest to ask it about.
pub(crate) struct NoWeights;

impl NoWeights {
    fn not_downloaded(manifest: &WeightManifest) -> Result<(), WeightError> {
        Err(WeightError::NotDownloaded {
            endpoint: manifest.endpoint.clone(),
        })
    }
}

impl WeightStore for NoWeights {
    fn manifests(&self) -> &[WeightManifest] {
        &[]
    }

    fn status(&self, manifest: &WeightManifest) -> ModelStatus {
        unreachable!("no catalog lists {}", manifest.endpoint)
    }

    fn is_downloaded(&self, _: &WeightManifest) -> bool {
        false
    }

    fn lets_jobs_download(&self) -> bool {
        false
    }

    fn consent_gap(&self, _: &WeightManifest) -> ConsentGap {
        ConsentGap::default()
    }

    fn agree_to_download(&self, manifest: &WeightManifest) -> Result<(), WeightError> {
        Self::not_downloaded(manifest)
    }

    fn accept_licences(&self, manifest: &WeightManifest) -> Result<(), WeightError> {
        Self::not_downloaded(manifest)
    }

    fn download(
        &self,
        manifest: &WeightManifest,
        _: &mut WeightWatch<'_>,
    ) -> Result<(), WeightError> {
        Self::not_downloaded(manifest)
    }

    fn verify(
        &self,
        manifest: &WeightManifest,
        _: &mut WeightWatch<'_>,
    ) -> Result<(), WeightError> {
        Self::not_downloaded(manifest)
    }

    fn delete(&self, manifest: &WeightManifest) -> Result<(), WeightError> {
        Self::not_downloaded(manifest)
    }
}
