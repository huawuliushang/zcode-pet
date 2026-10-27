/**
 * 插件缓存版本目录的识别与比较（纯逻辑）。
 *
 * 为什么需要这层：
 *   ZCode 市场安装插件时按版本各缓存一份（
 *   `~/.zcode/cli/plugins/cache/<marketplace>/zcode-pet/<版本>/`），装新版**不删旧版**。
 *   每份插件自带约 380MB 的 Electron 运行时 + webm 素材，装三次就是 1.2GB 的死重。
 *   桌宠启动时用这里挑出比自己旧的同级版本目录删掉。
 *
 * 关键取舍——**用目录名，不用 app.getVersion()**：
 *   缓存目录名跟的是插件清单（plugin.json）的版本，而 app/package.json 的
 *   version 是另一套号（历史上长期是 0.1.0）。若按 app 版本比较，会把包括
 *   自己在内的所有目录判成"过期"，直接自杀。目录名是 ZCode 实际拉起时选中的
 *   那个号，用它比较天然自洽。
 *
 * 只放可单测的纯函数；`readdir`/`rm` 这些 IO 在 `src/main/index.ts` 里。
 * 版本号只支持本插件实际使用的形态：`x.y.z` 或 `x.y.z-预发布`，不做完整 semver。
 */

/** 宽松 semver 形态：`主.次.补丁` + 可选 `-预发布`。解析失败返回 null。 */
export type PluginVersion = {
  major: number;
  minor: number;
  patch: number;
  /** 预发布段按 `.` 拆开的标识符；正式版为空数组。 */
  pre: string[];
};

/** 解析版本目录名；不是版本形态（如 `zcode-pet`、`app`）返回 null。 */
export const parseVersion = (name: string): PluginVersion | null => {
  const dash = name.indexOf('-');
  const core = dash === -1 ? name : name.slice(0, dash);
  const parts = core.split('.');
  if (parts.length !== 3) return null;
  const nums = parts.map((p) => (/^\d+$/.test(p) ? Number.parseInt(p, 10) : NaN));
  if (nums.some((n) => !Number.isInteger(n))) return null;
  const pre = dash === -1 ? [] : name.slice(dash + 1).split('.');
  // 空预发布段（形如 `0.2.3-`）不认，避免奇怪的目录名混进来
  if (pre.length === 1 && pre[0] === '') return null;
  return { major: nums[0], minor: nums[1], patch: nums[2], pre };
};

/** 按 semver 优先级比较：非预发布 > 预发布，数字段按数值比（0.10 > 0.9）。 */
export const compareVersions = (a: string, b: string): number => {
  const va = parseVersion(a);
  const vb = parseVersion(b);
  // 不可解析的名字排最后（调用方应该先用 parseVersion 过滤，这里只是兜底有序）
  if (!va || !vb) return va ? -1 : vb ? 1 : 0;
  if (va.major !== vb.major) return va.major - vb.major;
  if (va.minor !== vb.minor) return va.minor - vb.minor;
  if (va.patch !== vb.patch) return va.patch - vb.patch;
  // 正式版 > 预发布（semver 规则：1.0.0 > 1.0.0-alpha）
  if (va.pre.length === 0 || vb.pre.length === 0) return vb.pre.length - va.pre.length;
  return comparePre(va.pre, vb.pre);
};

/** 预发布段：纯数字标识符按数值比且小于字母标识符；都相同时段数少的小。 */
const comparePre = (a: string[], b: string[]): number => {
  const len = Math.min(a.length, b.length);
  const kind = (id: string) => (/^\d+$/.test(id) ? 0 : 1);
  for (let i = 0; i < len; i += 1) {
    const [x, y] = [a[i], b[i]];
    if (x === y) continue;
    if (kind(x) !== kind(y)) return kind(x) - kind(y);
    return kind(x) === 0 ? Number.parseInt(x, 10) - Number.parseInt(y, 10) : x < y ? -1 : 1;
  }
  return a.length - b.length;
};

/**
 * 从同级目录名里挑出**严格更旧**的版本目录（按 semver 升序返回）。
 *
 * 只删"严格更旧"是安全边界：
 *   - 同版本：可能是自己，绝不动；
 *   - 更新版本：可能是装完还没启动的新版（旧实例还占着单实例锁时新实例起不来），
 *     删了会让下次会话拉不起桌宠。
 * 不含版本形态的名字（如源码仓的 `zcode-pet`、发行目录的 `app`）一律忽略。
 */
export const pickStaleVersionDirs = (names: string[], ownVersion: string): string[] => {
  const own = parseVersion(ownVersion);
  if (!own) return [];
  return names
    .filter((name) => {
      const v = parseVersion(name);
      return v !== null && compareVersions(name, ownVersion) < 0;
    })
    .sort(compareVersions);
};
