// docs 检查：架构依赖表 ↔ 真实 import 图、宿主版本矩阵 ↔ 源码注释版本 token、
// ROADMAP 结构与退役 ID。
import { join } from "node:path";
import {
	ROOT,
	byCodeUnit,
	commentLines,
	isDir,
	isFile,
	listDir,
	readText,
	sectionBody,
	tableRows,
	walkFiles,
} from "./util.mjs";

const ARCH_PATH = "docs/spec/architecture.md";
const COMPAT_PATH = "docs/spec/areas/host-compat.md";
const ROADMAP_PATH = "ROADMAP.md";

/** 真实 import 图：src/*.mjs → 同目录相对依赖集合；同时返回悬空依赖问题。 */
function realImportGraph() {
	const srcDir = join(ROOT, "src");
	const files = listDir(srcDir, (entry) => entry.isFile() && entry.name.endsWith(".mjs"));
	const graph = new Map();
	const problems = [];
	for (const name of files) {
		const fileKey = `src/${name}`;
		const text = readText(join(srcDir, name));
		const deps = new Set();
		if (text !== null) {
			const patterns = [
				/^\s*import\s+(?:[^"'\n]*?\s+from\s+)?["'](\.\/[^"']+)["']/gm, // 静态 import（单双引号）
				/import\(\s*["'](\.\/[^"']+)["']\s*\)/g, // 动态 import
				/require\(\s*["'](\.\/[^"']+)["']\s*\)/g, // require
			];
			for (const pattern of patterns) {
				for (const match of text.matchAll(pattern)) {
					const relative = match[1].replace(/^\.\//, "").replace(/[?#].*$/, "");
					const target = `src/${relative}`;
					deps.add(target);
					if (!isFile(join(ROOT, target))) problems.push(`${fileKey} 导入了不存在的 ${target}`);
				}
			}
		}
		graph.set(fileKey, deps);
	}
	return { graph, problems };
}

/** 解析 architecture.md 依赖表；返回 {rows: Map<file, Set<dep>>, problems}。 */
function parseDependencyTable() {
	const text = readText(join(ROOT, ARCH_PATH));
	if (text === null) return { missing: true };
	const body = sectionBody(text, "## 分层与依赖");
	if (body === null) return { missingSection: true };
	const rows = new Map();
	const problems = [];
	let dataRows = 0;
	for (const cells of tableRows(body)) {
		dataRows += 1;
		const first = cells[0] ?? "";
		const fileMatch = first.match(/^`(src\/[^`]+\.[cm]?js)`$/);
		if (!fileMatch) {
			problems.push(`行「${first}」第一列不是单个反引号 src/*.mjs`);
			continue;
		}
		const file = fileMatch[1];
		if (rows.has(file)) {
			problems.push(`${file} 出现多行`);
			continue;
		}
		const depCell = (cells[1] ?? "").trim();
		const deps = new Set();
		if (depCell !== "无") {
			for (const raw of depCell.split(/[,，、]/)) {
				const dep = raw.trim();
				if (!dep) continue;
				const depMatch = dep.match(/^`(src\/[^`]+)`$/);
				if (!depMatch) {
					problems.push(`${file} 依赖列「${dep}」不是反引号 src 路径`);
					continue;
				}
				deps.add(depMatch[1]);
			}
		}
		rows.set(file, deps);
	}
	if (dataRows === 0) problems.push("章节内没有表格数据行");
	return { rows, problems };
}

function checkArchitecture(rep) {
	const parsed = parseDependencyTable();
	if (parsed.missing) {
		rep.fail("docs/architecture 依赖表", `${ARCH_PATH} 不存在`);
		return;
	}
	if (parsed.missingSection) {
		rep.fail("docs/architecture 依赖表", `缺少精确标题「## 分层与依赖」`);
		return;
	}
	const { graph, problems } = realImportGraph();
	const allProblems = [...parsed.problems];
	for (const [file, actualDeps] of graph) {
		if (!parsed.rows.has(file)) {
			allProblems.push(`缺行 ${file}`);
			continue;
		}
		const docDeps = parsed.rows.get(file);
		const missing = [...actualDeps].filter((dep) => !docDeps.has(dep)).sort(byCodeUnit);
		const extra = [...docDeps].filter((dep) => !actualDeps.has(dep)).sort(byCodeUnit);
		if (missing.length || extra.length) {
			allProblems.push(`${file}: 文档=[${[...docDeps].sort(byCodeUnit).join(", ") || "无"}] 实际=[${[...actualDeps].sort(byCodeUnit).join(", ") || "无"}]`);
		}
	}
	for (const file of parsed.rows.keys()) {
		if (!graph.has(file)) allProblems.push(`表中有仓库内不存在的 ${file}`);
	}
	if (allProblems.length === 0) {
		const files = [...graph.keys()].sort(byCodeUnit);
		rep.ok("docs/architecture 依赖表", `${files.length} 个模块与真实 import 图一致`);
	} else {
		rep.fail("docs/architecture 依赖表", allProblems.slice(0, 8).join("；"));
	}
}

/** src/** 全部注释里的 0.X.Y 版本 token（广口径）。 */
function commentVersionTokens() {
	const tokens = new Set();
	for (const relative of walkFiles(join(ROOT, "src"))) {
		if (!relative.endsWith(".mjs")) continue;
		const text = readText(join(ROOT, "src", relative));
		if (text === null) continue;
		for (const line of commentLines(text)) {
			for (const match of line.matchAll(/\b0\.\d\.\d\b/g)) tokens.add(match[0]);
		}
	}
	return tokens;
}

function normalizeVersion(cell) {
	let text = cell.trim().replace(/^`|`$/g, "").replace(/^v/i, "");
	if (/^0\.\d$/.test(text)) text = `${text}.0`;
	return /^0\.\d\.\d$/.test(text) ? text : null;
}

function checkCompatibility(rep) {
	const text = readText(join(ROOT, COMPAT_PATH));
	if (text === null) {
		rep.fail("docs/compatibility 宿主矩阵", `${COMPAT_PATH} 不存在`);
		return;
	}
	const body = sectionBody(text, "## 宿主矩阵");
	if (body === null) {
		rep.fail("docs/compatibility 宿主矩阵", "缺少精确标题「## 宿主矩阵」");
		return;
	}
	const docVersions = new Set();
	const problems = [];
	for (const cells of tableRows(body)) {
		const version = normalizeVersion(cells[0] ?? "");
		if (version === null) {
			problems.push(`行「${cells[0] ?? ""}」第一列不是版本号`);
			continue;
		}
		if (docVersions.has(version)) problems.push(`版本 ${version} 出现多行`);
		docVersions.add(version);
	}
	if (docVersions.size === 0) problems.push("章节内没有版本数据行");
	const codeVersions = commentVersionTokens();
	const missing = [...codeVersions].filter((version) => !docVersions.has(version)).sort(byCodeUnit);
	const extra = [...docVersions].filter((version) => !codeVersions.has(version)).sort(byCodeUnit);
	if (missing.length) problems.push(`文档缺少源码注释中的版本：${missing.join(", ")}`);
	if (extra.length) problems.push(`文档多出来源无注释的版本：${extra.join(", ")}`);
	if (problems.length === 0) {
		rep.ok("docs/compatibility 宿主矩阵", `版本集合 {${[...docVersions].sort(byCodeUnit).join(", ")}} 与源码注释一致`);
	} else {
		rep.fail("docs/compatibility 宿主矩阵", problems.slice(0, 8).join("；"));
	}
}

function checkRoadmap(rep) {
	const text = readText(join(ROOT, ROADMAP_PATH));
	if (text === null) {
		rep.fail("docs/roadmap 结构", `${ROADMAP_PATH} 不存在`);
		return;
	}
	const lines = text.split(/\r?\n/).map((line) => line.trim());
	const required = [
		"## 一句话愿景",
		"## 现在在哪（已经能用的）",
		"## 进行中（当前批次 / 里程碑）",
		"## 下一步（模糊方向，够指导拆解即可）",
		"## 暂缓 / 不做",
		"## 判断顺序的依据",
		"## 如何跟进",
	];
	const missing = required.filter((heading) => !lines.includes(heading));
	if (missing.length === 0) rep.ok("docs/roadmap 结构", "ROADMAP 章节标题齐备");
	else rep.fail("docs/roadmap 结构", `缺少标题：${missing.join(", ")}`);
	if (/as of \d{4}-\d{2}-\d{2}/.test(text)) rep.ok("docs/roadmap as-of", "含 as of 日期");
	else rep.fail("docs/roadmap as-of", "缺少 `as of YYYY-MM-DD` 日期");

	const retired = new Set();
	for (const match of text.matchAll(/\b(?:R-\d{2}-\d{3}|AC-\d{2}|M-\d{3})\b/g)) retired.add(match[0]);
	if (retired.size === 0) rep.ok("docs/roadmap 退役 ID", "不含 AgentMap 遗留 R-NN-NNN/AC-NN/M-NNN token（R-NNNN 需求编号允许）");
	else rep.fail("docs/roadmap 退役 ID", `出现退役 token：${[...retired].sort(byCodeUnit).slice(0, 10).join(", ")}`);
}

export function runDocs(rep) {
	checkArchitecture(rep);
	checkCompatibility(rep);
	checkRoadmap(rep);
	// RFC 索引检查随 RFC 归档退役（ADR-0002）：决策索引由 crafty check 与 docs/spec/decisions/README.md 负责。
}

export { realImportGraph, parseDependencyTable, commentVersionTokens };
