// licences：依赖许可证门（九类 always-mechanise 之一）。
// 用 pnpm 内建 `pnpm licenses list --json` 读取已安装依赖的许可证，拒绝 copyleft 与未知许可。
// 只依赖 pnpm 与 node_modules：CI 在安装依赖后运行；本地需先 `pnpm install --frozen-lockfile`。
import { spawnSync } from "node:child_process";
import { ROOT } from "./util.mjs";

/** 拒绝的许可证（正则，大小写不敏感）：强/弱 copyleft 与源码可用类许可。 */
const DENY = [
	/\bAGPL/i,
	/\bGPL/i,
	/\bSSPL/i,
	/\bCPAL\b/i,
	/\bEUPL/i,
	/\bCDDL\b/i,
	/\bBUSL\b/i,
	/\bCommons-Clause/i,
];

/** 未知/空许可证同样拒绝：没有许可就没有使用授权。 */
function licenceDenied(licence) {
	const text = String(licence ?? "").trim();
	if (text === "" || text.toLowerCase() === "unknown") return "未知/空许可证";
	return DENY.some((pattern) => pattern.test(text)) ? `copyleft/受限许可证 ${text}` : null;
}

function runPnpmLicenses() {
	const result = spawnSync("pnpm", ["licenses", "list", "--json"], {
		cwd: ROOT,
		encoding: "utf8",
		timeout: 120_000,
		env: { ...process.env, CI: process.env.CI ?? "1" },
	});
	if (result.error) throw new Error(`无法运行 pnpm licenses list --json：${result.error.message}`);
	if (result.status !== 0) {
		throw new Error(`pnpm licenses list --json 退出 ${result.status}：${(result.stderr ?? "").trim().slice(0, 300)}`);
	}
	let parsed;
	try {
		parsed = JSON.parse(result.stdout ?? "");
	} catch (error) {
		throw new Error(`pnpm licenses list --json 输出不是合法 JSON（${error.message.slice(0, 120)}）`);
	}
	const byLicence = parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {};
	const denied = [];
	const seen = new Set();
	for (const [licence, entries] of Object.entries(byLicence)) {
		const reason = licenceDenied(licence);
		if (reason === null) continue;
		for (const entry of Array.isArray(entries) ? entries : []) {
			const name = entry?.name ?? "?";
			const key = `${name}@${licence}`;
			if (seen.has(key)) continue;
			seen.add(key);
			denied.push(`${name}（${licence}）：${reason}`);
		}
	}
	return { licences: Object.keys(byLicence), denied };
}

export async function runLicences(rep) {
	let result;
	try {
		result = runPnpmLicenses();
	} catch (error) {
		rep.fail("licences/依赖清单", error.message);
		return;
	}
	if (result.licences.length === 0) {
		rep.fail("licences/依赖清单", "pnpm licenses list 为空：node_modules 未安装或解析失败，不能据此判定许可");
		return;
	}
	const allowed = result.licences.filter((licence) => licenceDenied(licence) === null);
	if (allowed.length === 0) {
		rep.fail("licences/允许清单", "没有任何允许的许可证，检查 pnpm licenses 输出");
		return;
	}
	rep.ok("licences/允许清单", `允许的许可证组 ${allowed.length} 个（${allowed.slice(0, 6).join(", ")}${allowed.length > 6 ? "…" : ""}）`);
	if (result.denied.length === 0) {
		rep.ok("licences/拒绝清单", "无 copyleft/未知许可证依赖");
		return;
	}
	rep.fail("licences/拒绝清单", result.denied.slice(0, 8).join("；"));
}
