// `shoot` with a stand-in demo, frames and needles but real Vision, for
// scripts/ui_test.py: `shoot.ts DEMO OUTDIR shoot|scan SCENES`. The frame of
// scene NAME is NAME.png in the working directory.
import { copyFileSync } from "node:fs";
import { basename } from "node:path";
import { parse } from "../options";
import { scan, sources } from "../privacy";
import { shoot, stage } from "../shoot";
import { script } from "../signals";

const [demo = "", out = "", mode, scenes = ""] = process.argv.slice(2);
sources.needles = async () => ["syntheticsecret"];
Object.assign(stage, {
  demoApp: demo,
  SCENES: ["overview", "approval", "history"],
  agentScenes: async () => [],
  load: async () => new Map(),
  isolation: () => [],
  scene: async () => {},
  undoScene: async () => {},
  sleep: async () => {},
  async control(request: string) {
    const path = request.match(/^capture (.*)/)?.[1];
    if (path) copyFileSync(basename(path, ".tmp"), path);
  },
} satisfies Partial<typeof stage>);
await script(() => mode === "scan"
  ? scan("", out)
  : shoot(parse(["shoot", "--no-build", "--size", "900x200", "--scale", "1", "--scenes", scenes, out])));
