import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";

const CHASM_SUBAGENT_VERSION = 1;
const UPDATE_THROTTLE_MS = 250;
const LIVE_TAIL_MAX_BYTES = 4096;
const TOOL_OUTPUT_MAX_BYTES = 16384;
const RESULT_TEXT_MAX_BYTES = 64 * 1024;
const KILL_GRACE_MS = 5000;

const PARAMETERS = {
	type: "object",
	properties: {
		description: {
			type: "string",
			description: "Short 3-5 word summary of the task",
		},
		prompt: {
			type: "string",
			description: "Full task instructions for the subagent",
		},
		model: {
			type: "string",
			description: "Optional model override (provider/id or model id)",
		},
		thinking: {
			type: "string",
			enum: ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
			description: "Optional thinking level override",
		},
		cwd: {
			type: "string",
			description: "Optional working directory (relative to current cwd or absolute)",
		},
	},
	required: ["description", "prompt"],
};

function getPiInvocation(args) {
	const currentScript = process.argv[1];
	const isBunVirtualScript =
		currentScript !== undefined &&
		(currentScript.startsWith("/$bunfs/root/") || /^[A-Za-z]:[\\/]~BUN[\\/]root[\\/]/.test(currentScript));
	if (currentScript && !isBunVirtualScript && fs.existsSync(currentScript)) {
		return { command: process.execPath, args: [currentScript, ...args] };
	}

	const execName = path.basename(process.execPath).toLowerCase();
	if (!/^(node|bun)(\.exe)?$/.test(execName)) {
		return { command: process.execPath, args };
	}

	return { command: process.env.CHASM_PI_BIN || "pi", args };
}

function contentText(content) {
	if (!Array.isArray(content)) return "";
	const parts = [];
	for (const part of content) {
		if (part && part.type === "text" && typeof part.text === "string") {
			parts.push(part.text);
		}
	}
	return parts.join("\n");
}

function thinkingText(content) {
	if (!Array.isArray(content)) return "";
	const parts = [];
	for (const part of content) {
		if (part && part.type === "thinking" && typeof part.thinking === "string") {
			parts.push(part.thinking);
		}
	}
	return parts.join("\n");
}

function truncateTailBytes(text, maxBytes) {
	if (!text || Buffer.byteLength(text, "utf8") <= maxBytes) return text;
	let start = Math.max(0, text.length - maxBytes);
	let slice = text.slice(start);
	while (Buffer.byteLength(slice, "utf8") > maxBytes) {
		slice = slice.slice(Math.max(1, Math.floor(slice.length / 8)));
	}
	return slice;
}

function truncateHeadBytes(text, maxBytes) {
	if (!text || Buffer.byteLength(text, "utf8") <= maxBytes) return text;
	let slice = text.slice(0, maxBytes);
	while (Buffer.byteLength(slice, "utf8") > maxBytes) {
		slice = slice.slice(0, Math.max(0, slice.length - Math.max(1, Math.floor(slice.length / 16))));
	}
	return `${slice}\n\n[output truncated]`;
}

function formatModel(provider, model) {
	if (typeof provider === "string" && provider && typeof model === "string" && model) {
		return `${provider}/${model}`;
	}
	return typeof model === "string" && model ? model : undefined;
}

export default function (pi) {
	if (!pi || typeof pi.on !== "function" || typeof pi.registerTool !== "function") {
		return;
	}

	let registered = false;

	pi.on("tool_result", (event) => {
		if (event?.toolName !== "subagent") return;
		const details = event.details;
		if (details?.chasmSubagent === CHASM_SUBAGENT_VERSION && (details.status === "failed" || details.status === "aborted")) {
			return { isError: true };
		}
	});

	pi.on("session_start", () => {
		if (registered) return;
		if (typeof pi.getAllTools === "function") {
			const existing = pi.getAllTools();
			if (Array.isArray(existing) && existing.some((t) => t && t.name === "subagent")) {
				return;
			}
		}
		registered = true;
		pi.registerTool({
			name: "subagent",
			label: "Subagent",
			description:
				"Run a self-contained task in an isolated Pi subagent and return its final response. Invoke multiple times in parallel for independent tasks.",
			promptSnippet: "Delegate a self-contained task to a subagent with an isolated context window",
			executionMode: "parallel",
			parameters: PARAMETERS,

			async execute(_toolCallId, params, signal, onUpdate, ctx) {
				const startedAt = Date.now();
				const description = typeof params?.description === "string" ? params.description.trim() : "";
				const prompt = typeof params?.prompt === "string" ? params.prompt : "";
				const explicitModel = typeof params?.model === "string" ? params.model.trim() : "";
				const explicitThinking = typeof params?.thinking === "string" ? params.thinking.trim() : "";
				const parentModel = ctx?.model ? formatModel(ctx.model.provider, ctx.model.id) : undefined;
				const requestedModel = explicitModel || parentModel;
				const inheritedThinking =
					!explicitModel && typeof ctx?.thinkingLevel === "string" && ctx.thinkingLevel ? ctx.thinkingLevel : undefined;
				const effort = explicitThinking || inheritedThinking;
				const baseCwd = ctx?.cwd || process.cwd();
				const effectiveCwd = typeof params?.cwd === "string" && params.cwd.trim() ? path.resolve(baseCwd, params.cwd) : baseCwd;

				const emit = (details, text = "") => {
					onUpdate?.({
						content: text ? [{ type: "text", text }] : [],
						details: { chasmSubagent: CHASM_SUBAGENT_VERSION, ...details },
					});
				};

				emit({
					kind: "start",
					description,
					prompt,
					model: requestedModel,
					effort,
				});

				if (signal?.aborted) {
					const errorMessage = "Subagent was aborted before starting";
					return {
						content: [{ type: "text", text: errorMessage }],
						details: {
							chasmSubagent: CHASM_SUBAGENT_VERSION,
							kind: "end",
							status: "aborted",
							model: requestedModel,
							effort,
							durationMs: Date.now() - startedAt,
							turns: 0,
							toolCalls: 0,
							tokens: 0,
							errorMessage,
						},
					};
				}

				const childArgs = ["--mode", "json", "-p", "--no-session"];
				if (requestedModel) childArgs.push("--model", requestedModel);
				if (effort) childArgs.push("--thinking", effort);
				// Pi treats a positional argument starting with `@` as a file attachment.
				const safePrompt = prompt.startsWith("@") ? ` ${prompt}` : prompt;
				childArgs.push("--", safePrompt);

				let resolvedModel;
				let turns = 0;
				let toolCalls = 0;
				let tokens = 0;
				let lastText = "";
				let stopReason;
				let errorMessage;
				let stderr = "";
				let wasAborted = false;
				const lastUpdateByTool = new Map();

				const outcome = await new Promise((resolve) => {
					const invocation = getPiInvocation(childArgs);
					let settled = false;
					let exited = false;
					let closed = false;
					let killTimer;
					let buffer = "";

					const handleLine = (line) => {
						if (!line.trim()) return;
						let ev;
						try {
							ev = JSON.parse(line);
						} catch {
							return;
						}
						if (!ev || typeof ev.type !== "string") return;

						switch (ev.type) {
							case "tool_execution_start": {
								if (typeof ev.toolCallId !== "string") return;
								toolCalls++;
								emit({
									kind: "tool_start",
									toolCallId: ev.toolCallId,
									toolName: typeof ev.toolName === "string" ? ev.toolName : "tool",
									args: ev.args && typeof ev.args === "object" ? ev.args : {},
								});
								return;
							}
							case "tool_execution_update": {
								if (typeof ev.toolCallId !== "string") return;
								const now = Date.now();
								const prev = lastUpdateByTool.get(ev.toolCallId) || 0;
								if (now - prev < UPDATE_THROTTLE_MS) return;
								const text = truncateTailBytes(contentText(ev.partialResult?.content), LIVE_TAIL_MAX_BYTES);
								if (!text) return;
								lastUpdateByTool.set(ev.toolCallId, now);
								emit({
									kind: "tool_update",
									toolCallId: ev.toolCallId,
									text,
								});
								return;
							}
							case "tool_execution_end": {
								if (typeof ev.toolCallId !== "string") return;
								lastUpdateByTool.delete(ev.toolCallId);
								const text = truncateHeadBytes(contentText(ev.result?.content), TOOL_OUTPUT_MAX_BYTES);
								emit({
									kind: "tool_end",
									toolCallId: ev.toolCallId,
									toolName: typeof ev.toolName === "string" ? ev.toolName : "tool",
									isError: Boolean(ev.isError),
									text,
								});
								return;
							}
							case "message_end": {
								const msg = ev.message;
								if (!msg || msg.role !== "assistant") return;
								turns++;
								const model = formatModel(msg.provider, msg.model);
								if (model) resolvedModel = model;
								const text = contentText(msg.content);
								const thinking = thinkingText(msg.content);
								if (text.trim()) lastText = text;
								if (typeof msg.stopReason === "string") stopReason = msg.stopReason;
								if (typeof msg.errorMessage === "string" && msg.errorMessage.trim()) {
									errorMessage = msg.errorMessage.trim();
								}
								const usage = msg.usage && typeof msg.usage === "object" ? msg.usage : undefined;
								const totalTokens = typeof usage?.totalTokens === "number" ? usage.totalTokens : 0;
								if (totalTokens > 0) tokens += totalTokens;
								emit({
									kind: "assistant_end",
									model: resolvedModel,
									text,
									thinking,
									usage: usage
										? {
												input: usage.input || 0,
												output: usage.output || 0,
												cacheRead: usage.cacheRead || 0,
												cacheWrite: usage.cacheWrite || 0,
												totalTokens,
												cost: usage.cost?.total || 0,
											}
										: undefined,
									stopReason,
									errorMessage,
								});
								return;
							}
							default:
								return;
						}
					};

					let proc;
					const finish = (res) => {
						if (settled) return;
						settled = true;
						closed = true;
						if (killTimer) clearTimeout(killTimer);
						if (signal) signal.removeEventListener("abort", abortProcess);
						resolve(res);
					};

					const abortProcess = () => {
						if (closed || exited || proc.exitCode !== null || proc.signalCode !== null) return;
						wasAborted = true;
						if (process.platform === "win32") {
							proc.kill();
							return;
						}
						if (!proc.kill("SIGTERM")) return;
						killTimer = setTimeout(() => {
							if (!closed && !exited) proc.kill("SIGKILL");
						}, KILL_GRACE_MS);
						killTimer.unref?.();
					};

					try {
						proc = spawn(invocation.command, invocation.args, {
							cwd: effectiveCwd,
							shell: false,
							stdio: ["ignore", "pipe", "pipe"],
						});
					} catch (err) {
						finish({ code: null, signal: null, spawnError: err instanceof Error ? err : new Error(String(err)) });
						return;
					}

					proc.stdout?.on("data", (chunk) => {
						const lines = chunk.toString("utf8").split("\n");
						lines[0] = buffer + lines[0];
						buffer = lines.pop() || "";
						for (const line of lines) handleLine(line);
					});
					proc.stderr?.on("data", (chunk) => {
						if (stderr.length < 16384) stderr += chunk.toString("utf8");
					});
					proc.on("exit", () => {
						exited = true;
					});
					proc.on("close", (code, termSignal) => {
						if (buffer.trim()) handleLine(buffer);
						finish({ code, signal: termSignal });
					});
					proc.on("error", (err) => {
						finish({ code: null, signal: null, spawnError: err });
					});

					if (signal) {
						if (signal.aborted) abortProcess();
						else signal.addEventListener("abort", abortProcess, { once: true });
					}
				});

				let status = "completed";
				if (wasAborted || stopReason === "aborted") {
					status = "aborted";
					errorMessage ||= "Subagent was aborted";
				} else if (outcome.spawnError) {
					status = "failed";
					errorMessage = `Failed to spawn subagent: ${outcome.spawnError.message}`;
				} else if (outcome.signal) {
					status = "failed";
					errorMessage ||= `Subagent terminated by signal ${outcome.signal}`;
				} else if (outcome.code !== 0) {
					status = "failed";
					errorMessage ||= stderr.trim() || `Subagent exited with code ${outcome.code}`;
				} else if (stopReason === "error") {
					status = "failed";
					errorMessage ||= "Subagent model call failed";
				}

				const resultText =
					status === "completed"
						? truncateHeadBytes(lastText || "(no output)", RESULT_TEXT_MAX_BYTES)
						: truncateHeadBytes(
								[errorMessage, stderr.trim(), lastText].filter((s, i, a) => s && a.indexOf(s) === i).join("\n\n") ||
									"(no output)",
								RESULT_TEXT_MAX_BYTES,
							);

				return {
					content: [{ type: "text", text: resultText }],
					details: {
						chasmSubagent: CHASM_SUBAGENT_VERSION,
						kind: "end",
						status,
						model: resolvedModel || requestedModel,
						effort,
						durationMs: Date.now() - startedAt,
						turns,
						toolCalls,
						tokens,
						errorMessage: status === "completed" ? undefined : errorMessage,
					},
				};
			},
		});
	});
}
