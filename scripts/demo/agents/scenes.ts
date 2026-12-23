// The agents scenario's scenes that `shoot` captures, and the prototype's
// matching states.
import { CALLERS, CARDS, LONG, NO_MODEL, SWEEP, TESTS, type Agent } from "./stories";

export interface AgentScene {
  name: string;
  /** The story it plays, and the moment of that story it shows. Each story
   * is set up in a demo of its own. */
  story: string;
  moment: string;
  /** The window's size, if not shoot's. */
  size?: string;
  /** The worktree whose layout is selected: the lead's, or main, which leaves
   * the lead's session not open. */
  worktree: "lead" | "main";
  /** The id of the target clicked once it is painted, if any. */
  click?: string;
  /** Whether that opens the agent pane. */
  pane: boolean;
  /** JavaScript that puts the prototype in the same state
   * (`proto.go(scenario, second, open agent)`). */
  proto: string;
}

const dockRow = ({ id }: Agent) => `subagent-dock-row-${id}`;
const openReport = ({ id }: Agent) => `subagent-report-open-${id}`;
const readReport = ({ id }: Agent) => `subagent-report-read-${id}`;

function scene(
  name: string, story: string, moment: string, proto: string,
  { click, pane = click !== undefined, size, worktree = "lead" }:
    Partial<Pick<AgentScene, "click" | "pane" | "size" | "worktree">> = {},
): AgentScene {
  return { name, story, moment, size, worktree, click, pane, proto };
}

/** In the order shoot takes them. A scene is named after its story and the
 * moment it shows, as the prototype's reference shots are. */
export const AGENT_SCENES: AgentScene[] = [
  scene("one-lead-idle", "one", "lead-idle", "proto.go('one', 60);"),
  scene("one-follow-up", "one", "follow-up", "proto.go('one', 103, 'a');", { click: dockRow(CARDS) }),
  // Narrow enough for the agent pane to be an overlay.
  scene("one-narrow", "one", "follow-up", "proto.go('one', 103, 'a');", { click: dockRow(CARDS), size: "1000x900" }),
  scene(
    "one-report-back", "one", "report-back",
    "proto.go('one', 'end'); proto.S.exp['r-a'] = true; proto.render();", { click: readReport(CARDS), pane: false },
  ),
  scene(
    "one-failed", "fail", "failed", "proto.S.ending = 'fail'; proto.go('one', 'end', 'a');",
    { click: openReport(CARDS) },
  ),
  scene(
    "one-stopped", "stop", "stopped", "proto.go('one', 150, 'a'); " +
      "proto.S.stopped.a = { t: 150, local: proto.A(proto.agent('a')).local }; proto.render();",
    { click: openReport(CARDS) },
  ),
  scene("three-fan-out", "three", "fan-out", "proto.go('multi', 19, 'c');", { click: dockRow(CALLERS) }),
  scene("three-needs-approval", "three", "needs-approval", "proto.go('multi', 150);"),
  // The prototype opens no other session, so it shows the moment the scene is
  // taken at.
  scene("three-sidebar", "three", "needs-approval", "proto.go('multi', 150);", { worktree: "main" }),
  scene(
    "three-all-reported", "three", "all-reported", "proto.go('multi', 150, 'b'); " +
      "proto.S.decide.b = { t: 150, v: 'allow' }; proto.S.t = endOf('multi'); proto.render();",
    { click: openReport(TESTS) },
  ),
  scene("six-agents", "many", "six", "proto.go('multi', 100);"),
  scene("six-long-title", "many", "six", "proto.go('multi', 100, 'c');", { click: dockRow(LONG) }),
  scene("six-tape", "many", "six", "proto.go('multi', 100, 'b');", { click: dockRow(SWEEP) }),
  scene("six-no-model", "many", "six", "proto.go('multi', 100, 'd');", { click: dockRow(NO_MODEL) }),
];
