/**
 * 渲染端全局桥类型（src/main/preload.cjs 注入的 window.petBridge）。
 *
 * 为什么单独一份 d.ts：桌宠窗口（renderer.ts）与设置窗口（settings.ts）共用同一份
 * preload、同一个桥，但两个入口各自写 `declare global` 会因形状不同而冲突
 * （interface Window 成员重复声明必须同型）。全局声明收敛在这一处，
 * 两个入口零 import 直接使用。
 */
import type { PetConfig, PetFacing, PetState } from '../shared/config.ts';
import type { AssetsInventory } from '../shared/user-assets.ts';
import type { TokenSpeedSample } from '../shared/token-speed.ts';
import type { DesktopGeometry, ZCodeHookEvent } from '../shared/types.ts';

/** 设置页拉取的信息（settings:get 的返回）。 */
export interface SettingsInfo {
  config: PetConfig;
  userFile: string;
  hasUserFile: boolean;
  /** 头像 URL（pet:// 协议；主进程按素材存在性在 GLM/鱼之间挑）。 */
  iconUrl: string;
}

/** 设置页写操作的返回（settings:save / settings:reset / settings:reveal）。 */
export type SettingsResult = { ok: true } | { ok: false; error: string };

declare global {
  interface Window {
    petBridge: {
      // ---------- 桌宠窗口用 ----------
      getInitialGeometry(): DesktopGeometry | null;
      getInitialConfig(): PetConfig | null;
      getInitialState(): PetState | null;
      setBounds(payload: unknown): void;
      setInteractive(interactive: boolean): void;
      setInputBusy(busy: boolean): void;
      reportFacing(facing: PetFacing): void;
      openSettings(): void;
      onTrayAction(cb: (action: string, anim?: string) => void): void;
      onZcodeEvent(cb: (event: ZCodeHookEvent, payload: Record<string, unknown>) => void): void;
      onTokenSpeed(cb: (sample: TokenSpeedSample) => void): void;
      onConfigChanged(cb: (config: PetConfig) => void): void;
      onDisplays(cb: (geo: unknown) => void): void;
      reportStatus(snapshot: Record<string, unknown>): void;
      hide(): void;
      onAct(cb: (action: string, label?: string) => void): void;
      getUserAnims(): Promise<string[]>;
      onUserAnimsChanged(cb: (anims: string[]) => void): void;
      // ---------- 设置窗口用 ----------
      getSettings(): Promise<SettingsInfo>;
      saveSettings(patch: unknown): Promise<SettingsResult>;
      resetSettings(): Promise<{ ok: boolean }>;
      revealConfig(): Promise<{ ok: boolean }>;
      listAssets(): Promise<AssetsInventory>;
      importAnims(): Promise<{ ok: true; imported: number; replaced: number; skipped: number }>;
      importPack(): Promise<
        | { ok: true; pack: string; imported: number; replaced: number; skipped: number }
        | { ok: true; canceled: true }
        | { ok: false; error: string }
      >;
      applyAssetPack(pack: string): Promise<SettingsResult>;
      deleteAssetAnim(source: 'loose' | 'pack', anim: string, pack?: string): Promise<SettingsResult>;
      deleteAssetPack(pack: string): Promise<SettingsResult>;
      previewAnim(anim: string): Promise<SettingsResult>;
    };
  }
}
