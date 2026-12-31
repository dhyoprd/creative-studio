# M4 live checks

What a person with a fal key has to see for themselves before M4 is proven for real ([#213](https://github.com/dhyoprd/creative-studio/issues/213)). None of it runs in CI. All of it once costs at most **$6.28** at fal, whose credit is prepaid, $10 at least.

Set a spending cap in your account at fal first. Give the key as `FAL_KEY` for one command at a time, and don't write it to a file.

| Check | Costs at most |
| --- | --- |
| 1. Each Endpoint once | $1.45949344 |
| 2. Each Camera Move in each form | $4.14609834 |
| 3. Faces | nothing |
| 4. The walkthrough, with its extra | $0.67 |

## 1. Each Endpoint once

```sh
FAL_KEY=... cargo run -p studio-app --example record_exchanges -- --rest live-checks/endpoints
```

It makes the least that each Endpoint sells, from this repository's own drawings, and writes what was sent and answered to `live-checks/endpoints`. That folder is ignored by git. The links in it are scrubbed, so look at the clips in your request history at fal.

- [ ] Each Endpoint says that it was made.
- [ ] `h3_by_a_camera`: the clip has 90 Frames at 24 a second. That H3 makes 22 and a multiple of 17 Frames is inferred, not stated by fal.
- [ ] `ltx_by_depth`: the clip has 25 Frames at 24 a second, and moves in time with its Control Map.
- [ ] `kling_flash_of_a_character` looks as good as its quality in the catalogue says, compared with `kling_of_a_character`. No board had rated Flash when it was set.
- [ ] What fal billed for each, by your usage page, is no more than was said. Post both in a comment on #213.
- [ ] Before a recording goes into `crates/studio-ml/recordings`, read all of it for account ids, signed links and faces. `cargo test -p studio-ml --test recordings` looks for the first two.

## 2. Each Camera Move in each form

See what it would make, for nothing:

```sh
cargo run -p studio-app --example m4_live_checks -- camera live-checks/camera
```

Then make it, all 32 clips:

```sh
FAL_KEY=... cargo run -p studio-app --example m4_live_checks -- camera live-checks/camera --pay
```

Open `live-checks/camera/Camera Moves.studio` in the app. Each Shot is named after the form and the Move, such as **path: pan left**. Select one, and watch its Take in the **Preview Viewport** beside the **Lens** view of the **Set Viewport**, which shows what was asked for.

- [ ] **path** (MiniMax H3 Max), 12 clips: each goes the same way as the Lens view, and about as far. Look at the pans, the rolls and up against down first: a wrong sign of an axis shows there.
- [ ] **named** (LTX 2.3), 6 clips: each goes the way of its name. How far is up to the Endpoint. Its Control Map is a bare ground that hardly steers. If a clip stands still, that may be the map and not the name.
- [ ] **words** (Veo 3.1 Lite), 14 clips: most go the way they were told. An Endpoint may not follow words; it counts as wrong if one goes the opposite way each time.

If a form goes the wrong way, correct its conversion: `crates/studio-ml/src/fal/models.rs` for the first two, and the sentences in `crates/studio-core/src/camera_fit.rs` for words.

## 3. Faces

Take a few videos made of people who agreed to that, and photos of each. A set of ten or more, some good and some that lost the person, says something. Keep all of them out of this repository.

```sh
cargo run -p studio-app --example m4_live_checks -- faces <folder of photos> <video> <video>
```

It runs on this machine only, and gives a verdict and numbers for each video, where 1 is the same picture.

- [ ] Videos in which you know the person again read **Holds** or **Unsure**, and those that show somebody else read **Drifted**.
- [ ] If not, change the cut-offs, `sure` (0.5) and `likely` (0.363), in `crates/studio-ml/src/local/catalog.rs`. `sure` was chosen by reasoning and not measured. Videos needn't be looked at again, as only measurements are kept.

## 4. The walkthrough

- [ ] Follow [the M4 demo](demo-m4.md), and fill in its run record.

## Afterwards

Correct what was wrong in the catalogue, give any other difference an issue of its own linked from #213, and delete `live-checks`.
