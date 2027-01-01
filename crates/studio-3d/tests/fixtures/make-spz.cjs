// Packs the splat of `make.py` with Niantic's own encoder, which calls this:
// `node make-spz.cjs <its numbers as JSON> <folder>`.

const fs = require("node:fs");
const path = require("node:path");

async function main([numbers, folder]) {
  const spz = await require("@adobe/spz").default();
  const { count, ...columns } = JSON.parse(fs.readFileSync(numbers, "utf8"));
  const systems = spz.CoordinateSystem;
  // Its version 0.3.2 turns the wrong axis over for RFD, LFD, RBU and LBU, which
  // what it writes doesn't agree with. So none of those is here.
  const files = [
    ["splat.spz", 4, 3, null],
    ["splat-degree-1.spz", 4, 1, null],
    ["splat-degree-0.spz", 4, 0, null],
    ["splat-2.spz", 2, 3, null],
    ["splat-3-z-up.spz", 3, 3, systems.RFU],
    ["splat-4-left-handed.spz", 4, 3, systems.RUF],
    ["splat-4-z-down-left-handed.spz", 4, 3, systems.LBD],
  ];
  for (const [name, version, shDegree, system] of files) {
    const cloud = { numPoints: count, shDegree, antialiased: false, extensions: [] };
    for (const [column, values] of Object.entries(columns)) {
      cloud[column] = new Float32Array(values);
    }
    const harmonics = ((shDegree + 1) ** 2 - 1) * 3;
    cloud.sh = cloud.sh.filter((_, nth) => nth % 45 < harmonics);
    if (system !== null) {
      const axes = new spz.SpzExtensionCoordinateSystemAdobe();
      axes.coordinateSystem = system;
      cloud.extensions = [axes];
    }
    const options = { version, from: systems.RDF, sh1Bits: 8, shRestBits: 8 };
    fs.writeFileSync(path.join(folder, name), spz.saveSpzToBuffer(cloud, options));
  }
}

main(process.argv.slice(2));
