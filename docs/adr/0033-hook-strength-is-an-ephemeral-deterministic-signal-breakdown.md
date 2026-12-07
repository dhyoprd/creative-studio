# Hook Strength is an ephemeral, deterministic breakdown of measured signals on video, not a retention prediction

The architecture spec describes the Hook Strength Evaluator as an AI agent that scores "content retention potential". We have no retention data to train or validate such a prediction, and we found no permissively licensed Model that makes one. So v1 Hook Strength claims less. It measures signals over a video's opening window (3 s by default): time to first face, motion energy, saliency and contrast, cut density, and audio onset and speech start. It combines them into a documented, versioned 0–100 weighted sum, always shown with its per-signal breakdown and never labelled as retention or virality. It scores rendered video only: a single Take, or the Timeline's opening rendered in one Format. Hook Variations, which are Script text (ADR-0021), are not ranked, since an LLM's guess at how strong a line of text is would be unvalidated too.

## Considered Options

- **A VLM critique Job**: rejected for v1. It would cost money on every score and stay unvalidated. It could come later as an optional, user-triggered extra.
- **A learned retention predictor**: rejected. There is no data and no permissively licensed Model for it.
- **A Hook Strength Node in the Shot's Node Graph**: rejected. A Node could not score the Timeline's opening, and an analysis would be welded into generation.
- **A score stored on the Take**: rejected. A Take records how its Assets were produced, and a deterministic score can be recomputed.

## Consequences

- Scoring runs outside any Run. A core command reaches `studio-biz` through a core trait that `studio-app` injects (ADR-0018). Face detection is a local YuNet analysis Job outside any Run, like agent Jobs (ADR-0020). The Timeline's opening is composited by the same offline pass as Export (ADR-0015).
- A score is returned as an event and kept as an evictable cache entry keyed by the content hash of the scored media or Timeline range, the Format, and the scorer version. It is never an Asset, never stored on a Take, and never saved in the project.
- Changing the weights or signals bumps the scorer version, so old cached scores are never compared with new ones.
- With face detection available on the CPU-fallback tier (ADR-0022), scoring works offline on every supported platform.
