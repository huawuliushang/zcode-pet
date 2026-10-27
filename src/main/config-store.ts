/**
 * 配置与运行时状态的落盘侧（node/Electron 主进程专用）。
 *
 * 分两个文件，职责刻意分开：
 *   - `config.jsonc`（用户偏好）：默认 + 用户层合并（规则见 shared/config.ts）。
 *     只在设置页保存/恢复默认时写入——频率低，且用户可能在里面手写注释和高级字段
 *     （animations 段），写入走「白名单 + 透传」保护既有内容。
 *   - `state.json`（运行时状态）：上次停留位置与朝向。拖拽/抛掷**每次停稳**都要记，
 *     频率高，绝不能混进 config.jsonc——否则用户手写的注释会被反复重写掉。
 *
 * 写 state.json 用防抖（1.5s）：拖拽停稳后往往紧跟漫游/小动作，等位置真正静止再落盘；
 * 退出时 flush 兜底，防抖未到期也被写出。
 */
import { existsSync, readFileSync, writeFileSync, mkdirSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';

import {
  assertCompleteConfig,
  buildUserConfig,
  mergeConfig,
  parseJsoncText,
  type PetConfig,
  type PetFacing,
  type PetState,
} from '../shared/config.ts';

/** state.json 写盘防抖：停稳后这么多毫秒内没有新位置才算真停了。 */
const STATE_DEBOUNCE_MS = 1500;

export class ConfigStore {
  private readonly defaultFile: string;
  private readonly userFile: string;
  private readonly stateFile: string;

  private config: PetConfig;
  private state: PetState;
  private stateTimer: NodeJS.Timeout | null = null;

  constructor(rootDir: string, userDataDir: string) {
    this.defaultFile = join(rootDir, 'assets', 'config.default.jsonc');
    this.userFile = join(userDataDir, 'config.jsonc');
    this.stateFile = join(userDataDir, 'state.json');
    this.config = this.load();
    this.state = this.loadState();
  }

  /** 当前生效配置（已合并、已校验、字段填满）。 */
  get(): PetConfig {
    return this.config;
  }

  /** 用户层配置文件路径（设置页「打开配置文件夹」用）。 */
  get userConfigPath(): string {
    return this.userFile;
  }

  /**
   * 重新读盘合并。保存/恢复默认/外部手改（托盘「重载配置」）后调用，
   * 返回新配置供调用方推给渲染端。
   */
  reload(warn?: (message: string) => void): PetConfig {
    this.config = this.load(warn);
    return this.config;
  }

  private load(warn?: (message: string) => void): PetConfig {
    // 内置默认是唯一默认值来源：坏了就是安装损坏，直接抛（不让桌宠带病跑起来）
    const base = parseJsoncText(readFileSync(this.defaultFile, 'utf8'));
    assertCompleteConfig(base);
    if (!existsSync(this.userFile)) return structuredClone(base);
    let overlay: Record<string, unknown> | undefined;
    try {
      overlay = parseJsoncText(readFileSync(this.userFile, 'utf8'));
    } catch (err) {
      // 用户层损坏不致命：按无用户层处理（全部回落默认），但必须告警点名文件
      (warn ?? console.warn)(`[zcode-pet] 用户配置解析失败，已按默认配置运行：${this.userFile}`, err);
      return structuredClone(base);
    }
    return mergeConfig(base, overlay, (message) => (warn ?? console.warn)(`[zcode-pet] ${message}`));
  }

  /**
   * 设置页保存：白名单重建 + 未提交字段透传（见 shared/config.ts 的 buildUserConfig）。
   * 非法提交返回 null（不落盘）；成功返回重载后的新配置。
   */
  save(patch: unknown): PetConfig | null {
    const existing = this.readUserRaw();
    const next = buildUserConfig(patch, existing);
    if (!next) return null;
    mkdirSync(join(this.userFile, '..'), { recursive: true });
    writeFileSync(this.userFile, JSON.stringify(next, null, 2) + '\n', 'utf8');
    return this.reload();
  }

  /**
   * 恢复默认 = 删除用户层文件。配置刚起步、没有存量包袱，不做 dsh 那套
   * 「把默认原文写入用户层」（那会让默认文件从此变成显式覆盖层，升级改默认不再生效）。
   */
  reset(): PetConfig {
    try {
      if (existsSync(this.userFile)) unlinkSync(this.userFile);
    } catch (err) {
      console.warn('[zcode-pet] 删除用户配置失败（恢复默认未完全生效）：', err);
    }
    return this.reload();
  }

  /** 读用户层原对象（JSONC 容忍）；不存在/损坏 → undefined。 */
  private readUserRaw(): Record<string, unknown> | undefined {
    if (!existsSync(this.userFile)) return undefined;
    try {
      return parseJsoncText(readFileSync(this.userFile, 'utf8'));
    } catch {
      return undefined;
    }
  }

  // ---------- 运行时状态（state.json） ----------

  get stateSnapshot(): PetState {
    return this.state;
  }

  /** 记录静止位置（渲染端停稳上报；persistPosition 关闭时忽略）。 */
  noteRestingPosition(x: number, y: number): void {
    if (!this.config.pet.persistPosition) return;
    this.state.lastPosition = { x: Math.round(x), y: Math.round(y) };
    this.queueStateWrite();
  }

  /** 记录朝向（翻转即记，写盘仍走防抖）。 */
  setFacing(facing: PetFacing): void {
    if (this.state.facing === facing) return;
    this.state.facing = facing;
    this.queueStateWrite();
  }

  /** 立即落盘（退出前兜底；无待写内容则跳过）。 */
  flushState(): void {
    if (!this.stateTimer) return;
    clearTimeout(this.stateTimer);
    this.stateTimer = null;
    this.writeState();
  }

  private queueStateWrite(): void {
    clearTimeout(this.stateTimer ?? undefined);
    this.stateTimer = setTimeout(() => {
      this.stateTimer = null;
      this.writeState();
    }, STATE_DEBOUNCE_MS);
    // 不拦退出：before-quit 会 flush
    this.stateTimer.unref?.();
  }

  private writeState(): void {
    try {
      mkdirSync(join(this.stateFile, '..'), { recursive: true });
      writeFileSync(this.stateFile, JSON.stringify(this.state), 'utf8');
    } catch (err) {
      // 状态写不进不影响本次会话（下次启动回落角落锚定），不值得打断用户
      console.warn('[zcode-pet] 位置状态写盘失败（重启将回默认位置）：', err);
    }
  }

  private loadState(): PetState {
    const fallback: PetState = { lastPosition: null, facing: 'left' };
    if (!existsSync(this.stateFile)) return fallback;
    try {
      const raw = JSON.parse(readFileSync(this.stateFile, 'utf8')) as unknown;
      if (!raw || typeof raw !== 'object') return fallback;
      const p = (raw as Record<string, unknown>).lastPosition;
      const facing = (raw as Record<string, unknown>).facing;
      const pos =
        p &&
        typeof p === 'object' &&
        Number.isFinite((p as Record<string, unknown>).x) &&
        Number.isFinite((p as Record<string, unknown>).y)
          ? { x: Number((p as Record<string, unknown>).x), y: Number((p as Record<string, unknown>).y) }
          : null;
      return { lastPosition: pos, facing: facing === 'right' ? 'right' : 'left' };
    } catch {
      return fallback; // 损坏按无状态处理
    }
  }
}
