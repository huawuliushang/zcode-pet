/**
 * 桌宠本体：动画播放、拖拽抛掷、点击回应、气泡。
 *
 * 渲染层的坐标系是 **CSS 像素（DIP）**，与主进程的 screen API / setBounds 同单位。
 * 宠物的"移动"由本页逐帧算出屏幕坐标 → 上报主进程 → 主进程移动窗口；
 * 本页不做窗口级定位（那样跨屏会很难处理）。
 *
 * 动画素材是 640×360 的 VP9-alpha webm，用两个 <video> 叠放做 A/B 切换，
 * 避免换动作时闪黑帧。
 */
import {
  estimateReleaseVelocity,
  hitBoxIn,
  springStep,
  throwStepRegion,
  throwSubsteps,
  trimTrail,
  type DragSample,
  type ThrowSpace,
} from '../shared/physics.ts';
import { planMove, anchorPixel } from '../shared/motion.ts';
import { clampPointToRegion, windowViewport } from '../shared/displays.ts';
import { pick, rollKind } from '../shared/pickers.ts';
import { MENU_ACTIONS } from '../shared/actions.ts';
import type { MenuAction } from '../shared/actions.ts';
import { CANVAS_H, FEET_Y, HIT_BOX, WINDOW_MARGIN_RATIO } from '../shared/constants.ts';
import { petDipSize, type PetConfig, type PetFacing } from '../shared/config.ts';
import type { DesktopGeometry } from '../shared/types.ts';

/**
 * 素材根 URL（pet:// 协议，主进程注册）。
 *
 * host 必须显式写成 `assets`：Chromium 会把 `pet:///webm/x` 里的空 host 折叠掉，
 * 变成 `pet://webm/x`（`webm` 成了 host），pathname 就少一段。
 * 拼 URL 时再带上子目录（`webm/`；字体在 assets 根）。
 */
export const ASSET_BASE = 'pet://assets/';

/**
 * 动画名映射（GLM 女仆角色，2026-10-23 转正）：素材来自 素材上游 v1.9.0 的 glm 角色包
 * （已由 scripts/port-glm-assets.mjs 转码成 640×360 VP9-alpha）。
 * 名字 = assets/webm 下的文件名。素材是 素材上游 衍生（非商用许可）：私有仓库自用
 * 直接入库，**转公开前必须清除**（见 README「素材来源」的 filter-repo 步骤）；
 * 原鱼素材已连历史一并移除（2026-10-27），无回落。
 */

/**
 * 一次性动画的「ended」看门狗超时（ms）。
 *
 * 为什么需要：空闲链/工作动画循环**完全依赖 `ended` 事件续播**——只要有一段动画的
 * ended 没来（WebM 时长元数据异常、加载被打断、解码卡住……），链就整体卡死在
 * 最后一帧，表现是"点了某个动作之后宠物再也不动了"。素材包各段实测 ~5.2s
 * （ffmpeg 解码全部干净），10s = 正常时长 + 充裕的加载余量；将来若引入长素材，
 * 这里要改成按时长计算。真到了 10s 还没 ended，就是播放出了问题，强制续链
 * 比永远僵着好——最坏情况是跳过这段动画。
 */
const ONCE_WATCHDOG_MS = 10000;

/**
 * 「换个动作」的可选目录（shared/actions.ts 的内置清单 + 用户素材合并结果）。
 * 初始为内置副本，主进程扫描结果经渲染端入口 setMenuActions 更新（用户素材增删/
 * 套件切换后）。走路（move-*）是位移素材，脱离漫游单播很怪，不进目录。
 */
const DEFAULT_MENU_ACTIONS: MenuAction[] = [...MENU_ACTIONS];

/** 启动期初始值：朝向与上次位置来自主进程的 state.json（见 shared/config.ts 的 PetState）。 */
export interface PetInit {
  facing: PetFacing;
  /** 上次停留位置（宠物包围盒左上角，屏幕 DIP）；null = 无记录，按配置角落锚定。 */
  restorePosition: { x: number; y: number } | null;
}

export class Pet {
  private root: HTMLElement;
  private stage!: HTMLDivElement;
  /** 两个 <video> 的公共容器：朝向镜像贴在它身上，命中区/气泡挂在 stage 上不被翻转。 */
  private videoBox!: HTMLDivElement;
  private hit!: HTMLDivElement;
  private bubble!: HTMLDivElement;
  /** tokens 速度角标（脚下；setSpeedBadge 控制显隐与文案）。 */
  private speedEl!: HTMLDivElement;

  /** 双缓冲的两个 video */
  private videos: HTMLVideoElement[] = [];
  /** 当前在前台的 video 下标 */
  private front = 0;
  /**
   * 播放代际：每次 play 自增。
   * 用来让**上一次**播放注册的 playing/ended 回调失效——否则快速连播时
   * 旧回调会把前台切到错误的 video 上（表现为动作闪一下又跳回去）。
   */
  private playToken = 0;
  /** 最近一次 play 请求的动画名（replay 排除连播用；与前台画面可能有一拍滞后）。 */
  private lastAnim = '';
  /** 朝向（默认素材原样朝左）；镜像贴在 videoBox 上，见 setFacing。 */
  private facing: PetFacing = 'left';
  /**
   * 转身标记：空闲链抽到 turn 后置位，这段动画播完（onAnimEnded）翻转朝向。
   * 之所以用标记而不是在 ended 回调里闭包，是因为 ended 统一走 onAnimEnded 一处路由。
   */
  private pendingFlip = false;
  /** ZCode 是否正在工作（工作期间禁止自主动作，见 setWorkMode）。 */
  private workMode = false;
  /** 工作档对应的动画名：工作模式下动画播完就重播它，保持"正在忙"的视觉（见 setWorkMode）。 */
  private workAnim: string | null = null;
  /** 右键菜单的自动收起定时器 */
  private menuTimer = 0;
  /** 「换个动作」当前目录（内置 ∪ 用户素材；右键选择页与 replay 共用一份）。 */
  private menuActions: MenuAction[] = DEFAULT_MENU_ACTIONS;
  /** 气泡的自动隐藏定时器（say() 每次先清掉上一次的，防旧定时器提前藏新气泡） */
  private bubbleTimer = 0;
  /** 一次性动画的 ended 看门狗（play() 每次先清；触发即强制续链，见 ONCE_WATCHDOG_MS） */
  private chainWatchdog = 0;

  private size: number;
  private height: number;
  private bottomPad: number;
  private margin: { t: number; r: number; b: number; l: number };

  /**
   * 当前生效配置（主进程合并后的成品，所有字段已填满已校验）。
   * 尺寸/物理/动画池/文案全从这里读——代码里不再有第二份默认值；
   * 热更新走 applyConfig（设置页保存后主进程推送）。
   */
  private cfg: PetConfig;

  /** 宠物包围盒左上角（屏幕 DIP 坐标） */
  private pos = { x: 0, y: 0 };

  private dragging = false;
  private dragTarget: { x: number; y: number } | null = null;
  private dragVel = { vx: 0, vy: 0 };
  /** 按下时指针相对宠物左上角的偏移（保证抓哪跟哪，不瞬移） */
  private grabOffset = { x: 0, y: 0 };
  private dragTrail: DragSample[] = [];
  private pressAt = 0;
  private moved = false;

  private throwState: { x: number; y: number; vx: number; vy: number } | null = null;
  private throwRaf = 0;
  private throwToken = 0;

  private dragRaf = 0;
  private moveRaf = 0;
  private moveToken = 0;

  private squashRaf = 0;
  private squashToken = 0;

  /** 桌面几何 */
  private geo: DesktopGeometry;
  /** 抛掷空间缓存（几何变化时重建） */
  private space: ThrowSpace;

  /** 当前是否上报了可交互状态（去重用） */
  private lastInteractive: boolean | null = null;
  /** 是否上报了输入忙碌 */
  private lastBusy = false;

  constructor(root: HTMLElement, geo: DesktopGeometry, cfg: PetConfig, init: PetInit) {
    this.root = root;
    this.cfg = cfg;
    this.size = petDipSize(cfg.pet.scale);
    this.height = (this.size * 9) / 16;
    this.bottomPad = (this.size * (CANVAS_H - FEET_Y)) / CANVAS_H;
    const m = this.size * WINDOW_MARGIN_RATIO;
    this.margin = { t: m, r: m, b: m, l: m };
    this.geo = geo;

    this.buildDom();
    this.space = this.buildSpace();

    // 初始位置：有上次停留位置 → 夹回现存显示器（上次那块屏可能已拔掉）；
    // 没有 → 按配置的角落锚定主屏。anchorPixel 传入 area 时返回的已是**绝对坐标**
    // （内部已加 area.x/y），不要再叠加 hull 原点——旧代码叠了一次，主屏不在原点的
    // 多屏布局下宠物会错位。
    if (init.restorePosition) {
      const fixed = clampPointToRegion(geo.areas, init.restorePosition.x, init.restorePosition.y);
      this.pos = { x: fixed.x, y: fixed.y };
    } else {
      const anchor = anchorPixel({
        corner: cfg.pet.position.corner,
        marginX: cfg.pet.position.marginX,
        marginY: cfg.pet.position.marginY,
        size: this.size,
        W: geo.hull.width,
        H: geo.hull.height,
        area: geo.areas[geo.primaryIndex],
      });
      this.pos = { x: anchor.x, y: anchor.y };
    }

    // 上次朝向（state.json）；相等时 setFacing 短路，不会重复上报主进程
    this.setFacing(init.facing);

    this.enterIdle();
    this.reportBounds();
  }

  // ---------- DOM ----------

  private buildDom(): void {
    this.stage = document.createElement('div');
    this.stage.className = 'pet-stage';
    this.stage.style.setProperty('--pet-size', `${this.size}px`);
    // 舞台摆在窗口的 (margin.l, margin.t)：窗口四周的外扩余量就是给气泡留的，
    // 宠物本体必须坐在余量**里面**，否则气泡会被窗口上缘切掉。
    this.stage.style.left = `${this.margin.l}px`;
    this.stage.style.top = `${this.margin.t}px`;

    // 视频容器：朝向镜像（scaleX(-1)）贴在这一层。
    // 不能贴在 stage 上——stage 里还有命中区和气泡，整层翻转会连气泡文字一起翻。
    this.videoBox = document.createElement('div');
    this.videoBox.className = 'pet-videobox';
    this.stage.appendChild(this.videoBox);

    for (let i = 0; i < 2; i++) {
      const v = document.createElement('video');
      v.className = 'pet-video';
      v.muted = true;
      v.loop = true;
      v.playsInline = true;
      v.autoplay = false;
      v.preload = 'auto';
      this.videoBox.appendChild(v);
      this.videos.push(v);
    }
    this.videos[0].classList.add('is-front');

    // 命中区：按 HIT_BOX 换算。舞台**没有**做 translateY(bottomPad)，
    // 640×360 画布底部自带的留白就是脚底垫高，所以这里传 0。
    const hb = hitBoxIn(this.size, 0);
    this.hit = document.createElement('div');
    this.hit.className = 'pet-hit';
    this.hit.style.left = `${hb.x}px`;
    this.hit.style.top = `${hb.y}px`;
    this.hit.style.width = `${hb.w}px`;
    this.hit.style.height = `${hb.h}px`;
    this.stage.appendChild(this.hit);

    // 气泡挂在**舞台里面**：这样它天然跟着宠物走（舞台在窗口里怎么挪，气泡就跟到哪），
    // 不会像挂在窗口上时那样与宠物错位。
    this.bubble = document.createElement('div');
    this.bubble.className = 'pet-bubble';
    this.bubble.style.setProperty('--f', `${Math.round(this.size * 0.0455)}px`);
    this.stage.appendChild(this.bubble);

    // tokens 速度角标：气泡的正对面（脚底下方），同样挂舞台里随宠物走。
    // 字号略小于气泡（--f 独立一份，applyConfig 改尺寸时一并重算）；
    // 窗口底部的外扩余量正好给它留出空间，溢出舞台边界的部分透明可见。
    this.speedEl = document.createElement('div');
    this.speedEl.className = 'pet-speed';
    this.speedEl.style.setProperty('--f', `${Math.round(this.size * 0.04)}px`);
    this.stage.appendChild(this.speedEl);

    this.root.appendChild(this.stage);

    this.bindInput();
  }

  // ---------- 动画 ----------

  /**
   * 播放指定动画（名称 = assets/webm 下的文件名，不含扩展名）。
   *
   * once = true 时播完走统一路由 onAnimEnded()（空闲链续播 / 工作动画循环），
   * 实现上用 `loop = false` + `ended` 事件，而不是轮询 currentTime——
   * 轮询既费 CPU，又会在切动画的瞬间误判。
   */
  play(name: string, once = false): void {
    if (!name) return;
    const token = ++this.playToken;
    this.lastAnim = name;
    // 新播放顶掉旧看门狗：看门狗只服务当前这一次播放
    window.clearTimeout(this.chainWatchdog);

    const next = 1 - this.front;
    const v = this.videos[next];
    const src = `${ASSET_BASE}webm/${encodeURIComponent(name)}.webm`;

    // 方向性素材自带镜像两份，播放即隐含朝向（绝不叠 scaleX，见 moveLeft/moveRight 配置注释）
    if (name === this.cfg.animations.moveRight) {
      this.setFacing('right');
    } else if (name === this.cfg.animations.moveLeft) {
      this.setFacing('left');
    }

    // 先让新动画真的开始播，再切前台（否则会闪一帧黑）
    v.addEventListener(
      'playing',
      () => {
        if (token !== this.playToken) return; // 已经被更新的 play 顶掉了
        this.videos[this.front].classList.remove('is-front');
        this.front = next;
        v.classList.add('is-front');
      },
      { once: true },
    );

    v.loop = !once;
    if (once) {
      v.addEventListener(
        'ended',
        () => {
          if (token !== this.playToken) return; // 已经被更新的 play 顶掉了
          window.clearTimeout(this.chainWatchdog);
          this.onAnimEnded();
        },
        { once: true },
      );
      // 看门狗：ended 没来也强制续链（否则整条链卡死在最后一帧，见 ONCE_WATCHDOG_MS）
      this.chainWatchdog = window.setTimeout(() => {
        if (token !== this.playToken) return;
        this.onAnimEnded();
      }, ONCE_WATCHDOG_MS);
    }

    v.src = src;
    v.currentTime = 0;
    void v.play().catch(() => {
      // 素材缺失/解码失败：保留旧画面，不崩
    });
  }

  /**
   * 一次性动画播完的统一路由。所有"播完之后去哪"的决策都收在这里：
   *   1. 工作模式下重播工作动画（保持"正在忙"的视觉，而不是缩回待机装没事）；
   *   2. 转身动画播完翻转朝向；
   *   3. 其余情况按权重续接空闲链（idle 段/小动作/转身/走两步）。
   */
  private onAnimEnded(): void {
    if (this.pendingFlip) {
      this.pendingFlip = false;
      this.setFacing(this.facing === 'left' ? 'right' : 'left');
    }
    if (this.workMode && this.workAnim) {
      this.play(this.workAnim, true);
      return;
    }
    this.pickNextChain();
  }

  /**
   * 空闲链的入口：进待机段。待机按**有限段**播放（once），播完按权重抽下一段——
   * 替代旧的"9~23 秒定时抽动作"：旧模型里两次动作之间隔着十几秒死气沉沉的待机，
   * 新模型每段（含待机）播完立刻接下一段，静置一分钟也能看到多段动作自然衔接。
   * 渲染层在回 idle 档时也要走这里（loop 的 idle 永远不触发 ended，链会断）。
   */
  enterIdle(): void {
    // 工作/拖拽/抛掷期间不打扰：运动结束后各自的收尾路径会自己调 enterIdle
    if (this.workMode || this.dragging || this.throwState) {
      return;
    }
    this.play(this.cfg.animations.idle, true);
    // 补一帧静止上报：抛掷/漫游的收口在置空 throwState 后不再逐帧上报，
    // 没有这一帧主进程就拿不到「速度为 0 的最终位置」，位置持久化会记错。
    this.reportBounds();
  }

  /** 空闲链续播：按权重抽下一段（idle 再来一段 / 原地小动作 / 转身 / 走两步）。 */
  private pickNextChain(): void {
    if (this.workMode || this.dragging || this.throwState) return;
    const kind = rollKind(Math.random(), this.cfg.animationWeights);
    if (kind === 'action') {
      // noMirror（含文字）的动画在镜像朝向时会反字，换个不镜像安全的
      const noMirror = this.cfg.animations.noMirror;
      const pool = this.cfg.animations.randomActions.filter((n) => !(this.facing === 'right' && noMirror.includes(n)));
      this.play(pick(pool.length ? pool : this.cfg.animations.randomActions), true);
    } else if (kind === 'turn') {
      this.pendingFlip = true;
      this.play(this.cfg.animations.turn, true);
    } else if (kind === 'move') {
      this.wander();
    } else {
      this.enterIdle();
    }
  }

  /**
   * 设置朝向并立即可见地翻转（贴在 videoBox 上，命中区/气泡不受影响）。
   * 变化时上报主进程（持久化到 state.json）；首帧恢复上次朝向后不会再重复报。
   */
  private setFacing(f: PetFacing): void {
    if (this.facing === f) return;
    this.facing = f;
    this.videoBox.style.transform = f === 'right' ? 'scaleX(-1)' : '';
    window.petBridge.reportFacing(f);
  }

  /**
   * 手动转身：立刻翻到另一面（右键菜单/托盘//pet 命令的入口）。
   *
   * 立翻而不用转身动画：手动操作要的是即时反馈，等一段 5.2s 的动画再翻太钝。
   * 如果正好有一段转身动画在播（pendingFlip 挂着），以手动操作为准清掉它——
   * 否则动画播完会把用户刚选的朝向又翻回去。
   */
  flipFacing(): void {
    this.pendingFlip = false;
    this.setFacing(this.facing === 'left' ? 'right' : 'left');
  }

  // ---------- 输入 ----------

  private bindInput(): void {
    this.hit.addEventListener('pointerenter', () => this.setInteractive(true));
    this.hit.addEventListener('pointerleave', () => {
      if (!this.dragging) this.setInteractive(false);
    });

    this.hit.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return;
      // 抓住 = 打断一切自动运动（抛掷/漫游），此刻起位置由手指说了算
      this.cancelThrow();
      this.cancelMove();
      this.hit.setPointerCapture(e.pointerId);
      this.dragging = true;
      this.moved = false;
      this.pressAt = performance.now();
      this.dragTrail = [];
      // 记住"抓在宠物身上的哪个点"：拖动时让这个点跟着指针，而不是把宠物左上角拽到指针上
      // （否则一按下宠物会瞬移，抓头抓脚都一样）。
      this.grabOffset = { x: e.screenX - this.pos.x, y: e.screenY - this.pos.y };
      this.dragTarget = { x: this.pos.x, y: this.pos.y };
      this.setBusy(true);
      this.hit.classList.add('dragging');
      // **每次按下都要重启跟随循环**：dragRaf 在松手时会被清零（循环自己退出），
      // 不重启的话只有第一次拖拽跟手，之后宠物纹丝不动。
      this.startDragLoop();
      // 拖拽期间播"被拖起来"的反馈动画（配置的 drag 段，GLM 包里是飞行循环）
      this.play(this.cfg.animations.drag);
    });

    this.hit.addEventListener('pointermove', (e) => {
      if (!this.dragging) return;
      const target = { x: e.screenX - this.grabOffset.x, y: e.screenY - this.grabOffset.y };
      if (Math.abs(target.x - this.dragTarget!.x) > 4 || Math.abs(target.y - this.dragTarget!.y) > 4) {
        this.moved = true;
      }
      this.dragTarget = target;
      this.dragTrail.push({ t: performance.now(), x: e.screenX, y: e.screenY });
      this.dragTrail = trimTrail(this.dragTrail, performance.now());
    });

    const endDrag = (e: PointerEvent) => {
      if (!this.dragging) return;
      this.dragging = false;
      this.hit.classList.remove('dragging');
      this.setBusy(false);
      try {
        this.hit.releasePointerCapture(e.pointerId);
      } catch {
        /* 指针已释放 */
      }

      const now = performance.now();
      const wasClick = !this.moved && now - this.pressAt < 400;

      if (wasClick) {
        this.onClick();
        return;
      }

      // 松手 → 估算初速并抛掷
      const v = estimateReleaseVelocity(this.dragTrail, now);
      if (v.vx === 0 && v.vy === 0) {
        this.enterIdle();
        return;
      }
      this.startThrow(v.vx, v.vy);
    };

    this.hit.addEventListener('pointerup', endDrag);
    this.hit.addEventListener('pointercancel', endDrag);

    // 右键菜单
    this.hit.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      this.showMenu(e);
    });
  }

  /** 点击回应：随机播一个点击动画 + Q 弹。 */
  private onClick(): void {
    this.play(pick(this.cfg.animations.clickResponses), true);
    this.squash(0.72, 220);
    this.say('嘿嘿', 1800);
  }

  // ---------- 拖拽与抛掷 ----------

  /** 拖拽跟手：弹簧插值到指针位置。 */
  startDragLoop(): void {
    const step = () => {
      if (!this.dragging) {
        this.dragRaf = 0;
        return;
      }
      const target = this.dragTarget;
      if (target) {
        const dt = 1 / 60;
        // 目标 = 指针位置 - 按下时的抓取偏移（这里简化为直接把包围盒左上角拉到指针）
        this.dragVel.vx = springStep(this.dragVel.vx, this.pos.x, target.x, dt, this.cfg.physics.throwPower);
        this.dragVel.vy = springStep(this.dragVel.vy, this.pos.y, target.y, dt, this.cfg.physics.throwPower);
        this.pos.x += this.dragVel.vx * dt;
        this.pos.y += this.dragVel.vy * dt;

        // 拖拽也夹在当前屏的边界内：不夹的话能把宠物拖到屏幕外，松手后它就丢了
        const b = this.space.bounds[this.currentScreen()];
        if (b) {
          this.pos.x = Math.min(Math.max(this.pos.x, b.minX), b.maxX);
          this.pos.y = Math.min(Math.max(this.pos.y, b.minY), b.maxY);
        }
        this.reportBounds();
      }
      this.dragRaf = requestAnimationFrame(step);
    };
    if (!this.dragRaf) this.dragRaf = requestAnimationFrame(step);
  }

  /** 松手抛掷：进入重力物理。 */
  private startThrow(vx: number, vy: number): void {
    // 取消拖拽跟随与漫游：三种运动互斥，否则会互相抢位置
    this.cancelDragLoop();
    this.cancelMove();
    let state: { x: number; y: number; vx: number; vy: number } = {
      x: this.pos.x,
      y: this.pos.y,
      vx,
      vy,
    };
    this.throwState = state;
    const token = ++this.throwToken;
    let last = performance.now();

    const step = () => {
      if (token !== this.throwToken) return;
      const now = performance.now();
      const dt = Math.min((now - last) / 1000, 0.05);
      last = now;

      // 高速时按位移分步，避免穿墙
      const subs = throwSubsteps(state.vx, state.vy, dt);
      const sub = dt / subs;
      for (let i = 0; i < subs; i++) {
        state = throwStepRegion(state, sub, this.space, this.cfg.physics);
      }
      this.throwState = state;

      this.pos.x = state.x;
      this.pos.y = state.y;
      this.reportBounds();

      // 落地挤压
      const b = this.space.bounds[this.currentScreen()];
      if (b && state.y >= b.maxY - 1 && Math.abs(state.vy) > 60) {
        this.squash(0.6, 220);
      }

      // 停下来了就交回控制权
      const still = Math.abs(state.vx) < 12 && Math.abs(state.vy) < 12;
      const grounded = b !== undefined && state.y >= b.maxY - 1;
      if (still || (grounded && Math.abs(state.vx) < 30)) {
        this.throwState = null;
        this.enterIdle();
        return;
      }
      this.throwRaf = requestAnimationFrame(step);
    };
    this.throwRaf = requestAnimationFrame(step);
  }

  /** Q 弹挤压。 */
  squash(amount: number, duration: number): void {
    // 新的挤压顶掉旧的：否则两段 transform 动画会互相覆盖
    this.cancelSquash();
    const token = ++this.squashToken;
    const start = performance.now();
    const stage = this.stage;
    const step = () => {
      if (token !== this.squashToken) {
        this.squashRaf = 0;
        return;
      }
      const u = (performance.now() - start) / duration;
      if (u >= 1) {
        stage.style.transform = '';
        this.squashRaf = 0;
        return;
      }
      const s =
        u < 0.45 ? 1 - (1 - amount) * (u / 0.45) ** 2 : amount + (1 - amount) * Math.min(1.12, 1 + 1.7 * (u - 0.45));
      stage.style.transform = `scaleY(${s})`;
      this.squashRaf = requestAnimationFrame(step);
    };
    this.squashRaf = requestAnimationFrame(step);
  }

  /** 停掉拖拽跟随循环。 */
  private cancelDragLoop(): void {
    if (this.dragRaf) {
      cancelAnimationFrame(this.dragRaf);
      this.dragRaf = 0;
    }
  }

  /** 停掉抛掷（拖拽/漫游开始时要打断上一次抛掷）。 */
  private cancelThrow(): void {
    this.throwToken++;
    if (this.throwRaf) {
      cancelAnimationFrame(this.throwRaf);
      this.throwRaf = 0;
    }
    this.throwState = null;
  }

  /** 停掉挤压动画（新的挤压应当顶掉旧的，否则两段 transform 会打架）。 */
  private cancelSquash(): void {
    this.squashToken++;
    if (this.squashRaf) {
      cancelAnimationFrame(this.squashRaf);
      this.squashRaf = 0;
    }
    this.stage.style.transform = '';
  }

  /** 停掉漫游。 */
  private cancelMove(): void {
    this.moveToken++;
    if (this.moveRaf) {
      cancelAnimationFrame(this.moveRaf);
      this.moveRaf = 0;
    }
  }

  // ---------- 自主行为 ----------

  /**
   * 工作模式：ZCode 正在跑的时候打开。
   *
   * 为什么需要：空闲链每隔几秒就会自己找个动作播（打个哈欠、害羞一下……），
   * 那会把"正在忙碌"的工作动画顶掉——用户看到的是宠物在自顾自玩，
   * 而 ZCode 其实正在编译。工作期间只允许工作动画。
   *
   * anim：当前工作档对应的动画名。工作模式下这段动画播完就**重播**——
   * 旧行为是播一次就缩回待机循环，长任务干到一半宠物看着像在摸鱼；
   * 重播虽然机械一点，但"正在忙"的信号是连续的。
   */
  setWorkMode(on: boolean, anim?: string): void {
    this.workMode = on;
    if (anim !== undefined) this.workAnim = anim;
    // 解锁后链的恢复不用这里管：正在播的那段（done 的庆祝 / error 的懊恼）播完
    // 会经 onAnimEnded 回到空闲链。这里抢着 enterIdle 反而会把庆祝动画拦腰打断。
  }

  /** 走两步。 */
  private wander(): void {
    const areas = this.geo.areas;
    const area = areas[this.currentScreen()] ?? areas[0];
    if (!area) return;

    const dir: 1 | -1 = Math.random() < 0.5 ? 1 : -1;
    const plan = planMove({
      cx: this.pos.x - area.x + this.size / 2,
      cy: this.pos.y - area.y + this.height / 2,
      W: area.width,
      H: area.height,
      dir,
      minDist: 60,
      maxDist: 220,
      margin: 20,
      halfW: this.size / 2,
      sideAllow: (HIT_BOX.x0 / 640) * this.size,
      // cx/cy 是**相对当前屏**的，areas 必须换算成同一原点，
      // 否则副屏（area.x ≠ 0）上永远判成"落点越界"，宠物一步都不肯走。
      areas: [{ x: 0, y: 0, width: area.width, height: area.height }],
    });
    if (!plan) return;

    const fromX = this.pos.x;
    const toX = area.x + plan.targetRatio * area.width - this.size / 2;
    const duration = 1400 + plan.totalRatio * 2000;
    const start = performance.now();
    const token = ++this.moveToken;

    // 方向性走路素材（moveLeft/moveRight）自带两份镜像，play() 里会按素材名自动设朝向，
    // 避免「往左滑、人往右跑」的错位。
    this.play(dir === 1 ? this.cfg.animations.moveRight : this.cfg.animations.moveLeft);

    const step = () => {
      if (token !== this.moveToken) {
        this.moveRaf = 0;
        return;
      }
      const u = Math.min((performance.now() - start) / duration, 1);
      const e = u < 0.5 ? 2 * u * u : 1 - (-2 * u + 2) ** 2 / 2;
      this.pos.x = fromX + (toX - fromX) * e;
      this.reportBounds();
      if (u < 1) {
        this.moveRaf = requestAnimationFrame(step);
      } else {
        this.moveRaf = 0;
        this.enterIdle();
      }
    };
    this.moveRaf = requestAnimationFrame(step);
  }

  // ---------- 气泡 ----------

  /**
   * 弹一段气泡文字。
   *
   * sticky = true 时不设隐藏定时器（工作气泡常驻），直到下一条 say / hideBubble 顶掉。
   * **每次进来必须先清掉上一次的隐藏定时器**：否则连续说话时，旧定时器会把
   * 刚弹出来的新气泡提前藏掉（表现为气泡闪一下就没）。
   */
  say(text: string, duration = 4000, kind = '', sticky = false): void {
    window.clearTimeout(this.bubbleTimer);
    this.bubbleTimer = 0;
    this.bubble.textContent = text;
    this.bubble.className = `pet-bubble is-on ${kind}`.trim();
    if (!sticky && duration > 0) {
      this.bubbleTimer = window.setTimeout(() => {
        this.bubble.classList.remove('is-on');
      }, duration);
    }
  }

  /** 立刻收起气泡（工作结束/出错后的兜底收口用）。 */
  hideBubble(): void {
    window.clearTimeout(this.bubbleTimer);
    this.bubbleTimer = 0;
    this.bubble.classList.remove('is-on');
  }

  // ---------- tokens 速度角标 ----------

  /**
   * 更新脚下的 tokens 速度角标；null = 隐藏。
   * 显隐时机由渲染层入口（renderer.ts）按工作状态决定，这里只管 DOM——
   * 数据面（样本到达）与展示面（状态机）解耦，缺数据不会破坏状态表现。
   */
  setSpeedBadge(text: string | null): void {
    if (text === null) {
      this.speedEl.classList.remove('is-on');
      return;
    }
    this.speedEl.textContent = text;
    this.speedEl.classList.add('is-on');
  }

  // ---------- 几何与上报 ----------

  private buildSpace(): ThrowSpace {
    const sideAllow = (HIT_BOX.x0 / 640) * this.size;
    const areas = this.geo.areas;
    return {
      bounds: areas.map((a) => ({
        minX: a.x - sideAllow,
        minY: a.y,
        maxX: a.x + a.width - this.size + sideAllow,
        maxY: a.y + a.height - this.height,
      })),
      areas,
      panels: this.geo.panels.length === areas.length ? this.geo.panels : areas,
      size: this.size,
      sideAllow,
    };
  }

  /** 当前所在屏的下标。 */
  private currentScreen(): number {
    const cx = this.pos.x + this.size / 2;
    const cy = this.pos.y + this.height / 2;
    for (let i = 0; i < this.geo.areas.length; i++) {
      const a = this.geo.areas[i];
      if (cx >= a.x && cx < a.x + a.width && cy >= a.y && cy < a.y + a.height) return i;
    }
    return this.geo.primaryIndex;
  }

  /** 几何更新（插拔屏 / 改分辨率）。 */
  updateGeometry(geo: DesktopGeometry): void {
    this.geo = geo;
    this.space = this.buildSpace();
    // 别把宠物落在空洞里
    const fixed = clampPointToRegion(geo.areas, this.pos.x, this.pos.y);
    this.pos.x = fixed.x;
    this.pos.y = fixed.y;
    this.reportBounds();
  }

  /** 把当前位置与尺寸上报主进程。 */
  private reportBounds(): void {
    const winW = this.size + this.margin.l + this.margin.r;
    const winH = this.height + this.margin.t + this.margin.b;
    // 窗口左上角 = 宠物包围盒左上角 − 外扩余量
    // （舞台在窗口内的偏移正好是 margin.l/margin.t，两者必须一致，否则鱼会贴到窗口边上）
    const winX = this.pos.x - this.margin.l;
    const winY = this.pos.y - this.margin.t;

    window.petBridge.setBounds({
      x: winX,
      y: winY,
      width: winW,
      height: winH,
      boxX: this.pos.x,
      boxY: this.pos.y,
      size: this.size,
      bottomPad: this.bottomPad,
      vx: this.throwState?.vx ?? 0,
      vy: this.throwState?.vy ?? 0,
      marginL: this.margin.l,
      marginT: this.margin.t,
    });
  }

  private setInteractive(v: boolean): void {
    if (this.lastInteractive === v) return;
    this.lastInteractive = v;
    window.petBridge.setInteractive(v);
  }

  private setBusy(v: boolean): void {
    if (this.lastBusy === v) return;
    this.lastBusy = v;
    window.petBridge.setInputBusy(v);
  }

  // ---------- 右键菜单 ----------

  private showMenu(e: MouseEvent): void {
    const menu = document.getElementById('menu');
    if (!menu) return;
    // 必须先清空：从选择页「返回」或再次右键时，menu 里还留着上一次的内容，
    // 不清就是往下堆（曾经因此出现选择页+两份主菜单叠在一起的事故）。
    menu.innerHTML = '';

    const add = (label: string, fn: () => void) => {
      const b = document.createElement('button');
      b.textContent = label;
      b.addEventListener('click', () => {
        this.closeMenu();
        fn();
      });
      menu.appendChild(b);
    };
    const sep = () => {
      const hr = document.createElement('hr');
      menu.appendChild(hr);
    };

    add('打个招呼', () => {
      this.play('wave', true);
      this.say('你好呀', 2000);
    });
    // 不是直接随机播——进选择页让用户点名（或选「随机来一个」）
    add('换个动作', () => this.showActionMenu(e));
    add('摸摸头', () => {
      this.play('emotion-starry', true);
      this.squash(0.75, 240);
    });
    add('转个身', () => {
      this.flipFacing();
      this.say('咦，这边？', 1800);
    });
    sep();
    add('回到初始位置', () => this.resetPosition());
    add('设置', () => window.petBridge.openSettings());
    add('隐藏我', () => window.petBridge.hide());

    this.openMenu(e);
  }

  /**
   * 「换个动作」的选择页：随机 + 按目录点名（shared/actions.ts）。
   * 复用同一个 #menu 元素重绘内容——点外面关闭的监听还挂在元素上，继续有效。
   * 动作按钮放进两列网格（.pet-menu-grid），17 个动作不至于把菜单拉成一条长条。
   */
  private showActionMenu(e: MouseEvent): void {
    const menu = document.getElementById('menu');
    if (!menu) return;
    menu.innerHTML = '';

    const add = (parent: HTMLElement, label: string, fn: () => void) => {
      const b = document.createElement('button');
      b.textContent = label;
      b.addEventListener('click', () => {
        this.closeMenu();
        fn();
      });
      parent.appendChild(b);
    };
    const sep = () => {
      const hr = document.createElement('hr');
      menu.appendChild(hr);
    };

    add(menu, '随机来一个', () => this.replay());
    sep();
    const grid = document.createElement('div');
    grid.className = 'pet-menu-grid';
    for (const a of this.menuActions) {
      add(grid, a.label, () => this.playAction(a.anim, a.label));
    }
    menu.appendChild(grid);
    sep();
    add(menu, '返回', () => this.showMenu(e));

    // 选择页比主菜单高：放宽自动收起到 12 秒（openMenu 默认 6 秒读不完目录），
    // 且重绘后尺寸变了，要按新 rect 重新贴光标。
    this.openMenu(e, 12000);
  }

  /**
   * 让 #menu 以当前内容显示出来：贴光标、不出屏幕可视区，登记点外关闭与自动收起。
   * 主菜单与选择页共用（选择页自动收起更宽）。
   */
  private openMenu(e: MouseEvent, autoCloseMs = 6000): void {
    const menu = document.getElementById('menu');
    if (!menu) return;

    menu.classList.add('is-open');
    // 夹取矩形 = 窗口 ∩ 所在屏工作区（窗口局部坐标），**不是窗口本身**：
    // 窗口为气泡留空间向四周外扩了半个宠物尺寸，宠物贴屏幕边时外扩区在屏幕外，
    // 只按窗口夹取会让菜单掉进出屏区被 OS 裁掉（表现为右下角右键时下半截点不到）。
    const area = this.geo.areas[this.currentScreen()] ?? this.geo.areas[this.geo.primaryIndex];
    const fallback = { x: 0, y: 0, width: window.innerWidth, height: window.innerHeight };
    const win = {
      x: this.pos.x - this.margin.l,
      y: this.pos.y - this.margin.t,
      width: fallback.width,
      height: fallback.height,
    };
    // 无屏信息 / 窗口完全出屏时退回整窗（窗口全在屏内时两者本就相等）
    const vp = (area && windowViewport(win, area)) || fallback;
    // 菜单比可视区还高（小尺寸宠物贴底 + 动作选择页）时封顶 + 内部滚动，
    // 否则下面的夹取只会把它顶到可视区外，底部照样点不到。
    menu.style.maxHeight = `${Math.max(120, vp.height - 8)}px`;
    // 贴着光标放（rect 必须在内容与 maxHeight 都就位之后再取，否则拿到未封顶的高度）
    const rect = menu.getBoundingClientRect();
    const x = Math.min(e.clientX, vp.x + vp.width - rect.width - 4);
    const y = Math.min(e.clientY, vp.y + vp.height - rect.height - 4);
    menu.style.left = `${Math.max(vp.x + 4, x)}px`;
    menu.style.top = `${Math.max(vp.y + 4, y)}px`;
    this.setBusy(true);

    const close = (ev: MouseEvent) => {
      if (!menu.contains(ev.target as Node)) {
        window.removeEventListener('mousedown', close);
        this.closeMenu();
      }
    };
    window.setTimeout(() => window.addEventListener('mousedown', close), 0);

    // 兜底：菜单开着不动一段时间自动收起。
    // 光靠"点外面关"不够——窗口只覆盖宠物周边，用户点到别的地方时我们收不到事件。
    window.clearTimeout(this.menuTimer);
    this.menuTimer = window.setTimeout(() => {
      window.removeEventListener('mousedown', close);
      this.closeMenu();
    }, autoCloseMs);
  }

  private closeMenu(): void {
    const menu = document.getElementById('menu');
    menu?.classList.remove('is-open');
    this.setBusy(false);
  }

  /** 回到初始位置（配置角落锚定主屏；anchorPixel 传 area 返回绝对坐标，不再叠加）。 */
  resetPosition(): void {
    const area = this.geo.areas[this.geo.primaryIndex] ?? this.geo.areas[0];
    if (!area) return;
    const anchor = anchorPixel({
      corner: this.cfg.pet.position.corner,
      marginX: this.cfg.pet.position.marginX,
      marginY: this.cfg.pet.position.marginY,
      size: this.size,
      W: area.width,
      H: area.height,
      area,
    });
    this.pos = { x: anchor.x, y: anchor.y };
    this.reportBounds();
  }

  /**
   * 热应用新配置（设置页保存/托盘重载后由主进程推送）。
   *
   * 物理参数/动画池/文案：换引用即生效（下次掷骰/播放/说话自然用新值）。
   * 尺寸是唯一要重排 DOM 的字段：舞台 CSS 变量、命中区、气泡字号、抛掷边界
   * 全部按尺寸派生，必须逐个重算，再把当前位置夹进新边界并立刻上报——
   * 窗口尺寸跟着 reportBounds 走，主进程 setBounds 照单全收，无需通知它。
   */
  applyConfig(next: PetConfig): void {
    const sizeChanged = next.pet.scale !== this.cfg.pet.scale;
    this.cfg = next;
    if (!sizeChanged) return;

    this.size = petDipSize(next.pet.scale);
    this.height = (this.size * 9) / 16;
    this.bottomPad = (this.size * (CANVAS_H - FEET_Y)) / CANVAS_H;
    const m = this.size * WINDOW_MARGIN_RATIO;
    this.margin = { t: m, r: m, b: m, l: m };
    this.stage.style.setProperty('--pet-size', `${this.size}px`);
    this.stage.style.left = `${this.margin.l}px`;
    this.stage.style.top = `${this.margin.t}px`;
    const hb = hitBoxIn(this.size, 0);
    this.hit.style.left = `${hb.x}px`;
    this.hit.style.top = `${hb.y}px`;
    this.hit.style.width = `${hb.w}px`;
    this.hit.style.height = `${hb.h}px`;
    this.bubble.style.setProperty('--f', `${Math.round(this.size * 0.0455)}px`);
    this.speedEl.style.setProperty('--f', `${Math.round(this.size * 0.04)}px`);
    this.space = this.buildSpace();

    // 变小后原位置可能出界（变大一般不会，但夹一下无害）
    const fixed = clampPointToRegion(this.geo.areas, this.pos.x, this.pos.y);
    this.pos.x = fixed.x;
    this.pos.y = fixed.y;
    this.reportBounds();
  }

  /**
   * 「换个动作」随机档（托盘子菜单「随机来一个」/右键选择页第一项）。
   *
   * 用当前目录池（含用户素材）+ 排除当前动画：连点两次至少换个样。注意 workMode
   * （ZCode 正在跑）不拦截——用户明确点了就要给反馈，只是这段动作播完后
   * onAnimEnded 会把工作动画接回来（工作优先级更高，让位是暂时的）。
   */
  replay(): void {
    const pool = this.menuActions.map((a) => a.anim);
    this.play(pick(pool, this.lastAnim), true);
  }

  /**
   * 更新「换个动作」目录（用户素材增删/套件切换后由渲染端入口转发合并结果）。
   * 空列表视为异常输入直接忽略——合并结果永远至少含内置目录，清空只会让
   * 「换个动作」变成空目录。
   */
  setMenuActions(actions: MenuAction[]): void {
    if (actions.length) this.menuActions = actions;
  }

  /** 播放用户点名的动作（选择子菜单/托盘目录），气泡报出动作名当确认。 */
  playAction(anim: string, label: string): void {
    this.play(anim, true);
    this.say(label, 1800);
  }
}
