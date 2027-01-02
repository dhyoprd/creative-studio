# Render Set: axes and pass conventions

This document describes the coordinate system, units, and pixel encodings of the passes produced by **Render Set** (video) and **Render Set still** (image).

## Coordinate system and units

- **Units:** metres (`1.0` = 1 m).
- **World axes (glTF right-handed):**
  - `+X`: right (when facing `-Z`)
  - `+Y`: up
  - `+Z`: backward (toward a default unrotated camera; the camera looks down `-Z`)
- **Camera space:**
  - `+X`: camera right
  - `+Y`: camera up
  - `+Z`: toward the camera (opposite the viewing direction)
  - Clipping range: near `0.05 m`, far `10,000 m`.
- **Lights:** glTF punctual light units — candela for point and spot lights, lux for directional lights. No shadows in v1.

## Passes

All passes are written losslessly (FFV1 `Rgb8` in Matroska for **Render Set**; PNG `Rgb8` for **Render Set still**) at full range BT.709.

| Pass | Content | Empty pixels | Edge sampling |
| --- | --- | --- | --- |
| `guide` | Shaded PBR meshes, Gaussian splats, and the Location's environment behind them, tone-mapped for an SDR display — matching the Set Viewport through the lens without grid, gizmos, or camera/light markers. | Environment colour/panorama, or dark neutral background if no environment is set. | 4× MSAA |
| `depth` | Normalised inverse axial distance `1 / z_cam` (distance measured along the camera's viewing axis, not radial distance from the lens). Near = white (`255`), far = black (`0`). Normalised once across the entire video (or across the single image for **Render Set still**), matching the **Depth map** Node. | Black (`0, 0, 0`) | 1× (hard edges) |
| `normals` | Unit surface normal in **camera space**, encoded linearly as `rgb = round((n * 0.5 + 0.5) * 255)` with no sRGB gamma curve: red (`R`) increases to the camera's right (`+X`), green (`G`) increases upward (`+Y`), and blue (`B`) increases toward the camera (`+Z`). A surface facing straight at the camera is `(128, 128, 255)`. Includes normal maps and cofactor scaling for uneven/mirrored transforms; splat normals are derived from the splat's crossing depth. | Black (`0, 0, 0`) | 1× (hard edges) |
| `ids` | One flat deterministic non-black RGB colour per Set Piece, derived solely from its `SetItemId` by reading its 24 low bits from LSB to MSB and interleaving them from MSB to LSB across R, G, and B. Identical across every Frame and every Run; no two Set Pieces in one Set share a colour. | Black (`0, 0, 0`) | 1× (hard edges) |

## Transparency and splats in hard-edge passes (`depth`, `normals`, `ids`)

- `OPAQUE` mesh materials always cover the pixel.
- `MASK` mesh materials cover the pixel where `alpha >= alphaCutoff`.
- `BLEND` mesh materials cover the pixel where `alpha > 0.5`.
- Gaussian splats cover the pixel where all their Gaussians in front of the meshes, those of every splat in the Set together, are more than half opaque. The Gaussian at which that happens gives `depth` and the Set Piece of `ids`. `normals` come from that depth and not from the Gaussians' own axes.
