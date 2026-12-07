# Project Charter: Open-Source AI Creative Studio Engine

## Executive Summary
This project aims to build an open-source, high-performance, Rust-native creative studio engine inspired by platforms like Higgsfield. The platform enables multi-modal video/image generation, precise virtual camera control, character identity locking, and agentic script-to-video automation using modular Rust crates.

---

## 1. Project Vision & Goals
* **High-Performance Infrastructure:** Leverage Rust's memory efficiency and zero-cost abstractions for real-time video composition and GPU memory management.
* **Modular Pipeline Architecture:** Allow developers to swap ML inference engines, node workflows, and UI layers seamlessly.
* **Open-Source Orchestration:** Provide a powerful alternative to closed-source video generation studios, supporting local runtimes and distributed GPU clusters.

---

## 2. Where the plan lives
This charter holds only the vision and goals. The plan itself lives in three places:

* **What v1 builds and in what order:** [Spec: studio-engine v1 umbrella](https://github.com/dhyoprd/creative-studio/issues/38), plus one milestone spec for each of M1–M13 as its sub-issues.
* **Why it is built that way:** the architecture decision records in [`docs/adr/`](docs/adr/).
* **What the words mean:** [`GLOSSARY.md`](GLOSSARY.md).
