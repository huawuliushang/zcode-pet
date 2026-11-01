/**
 * 设置页逻辑：读当前配置填表 → 保存时组装白名单字段提交主进程。
 *
 * 原生 DOM、无框架（与桌宠渲染层同一风格）。校验不在这里做——主进程用
 * shared/config.ts 的同一套规则校验，非法直接拒绝并带回错误文案；
 * 这里只负责把表单值组装成与配置结构一致的 patch。
 * 动画池（animations 段）不在表单里：那是给愿意手改 config.jsonc 的人留的，
 * 保存时主进程会从磁盘透传，不会被这次保存抹掉。
 */

// window.petBridge 的形状（含设置页专用方法）在 ./bridge.d.ts 的全局声明里。
/** settings:get 的返回（从全局桥类型推导，不在本地重复声明）。 */
type SettingsData = Awaited<ReturnType<Window['petBridge']['getSettings']>>;
type SaveResult = Awaited<ReturnType<Window['petBridge']['saveSettings']>>;

const $ = <T extends HTMLElement>(id: string): T => {
  const el = document.getElementById(id);
  if (!el) throw new Error(`找不到 #${id}`);
  return el as T;
};

const numInput = (id: string) => $<HTMLInputElement>(id);
const boolInput = (id: string) => $<HTMLInputElement>(id);

/** 工作档全集（状态文案页的档位列表与草稿模型都按它展开）。 */
const TEXT_STATES = ['idle', 'thinking', 'working', 'result', 'waiting', 'error', 'done'] as const;

type TextState = (typeof TEXT_STATES)[number];

/** 工作档 → 显示名（状态文案页的档位列表用；与 TEXT_STATES 同序，单一来源）。 */
const STATE_LABELS: Record<TextState, string> = {
  idle: '空闲',
  thinking: '思考中',
  working: '干活中',
  result: '整理结果',
  waiting: '等待批准',
  error: '出错',
  done: '完成',
};

const setStatus = (text: string, kind: '' | 'ok' | 'err' | 'dirty' = ''): void => {
  const el = $('status');
  el.textContent = text;
  el.className = kind;
};

/** 有没有改过表单（底部状态提示用；保存/恢复/重新回填后复位）。 */
let dirty = false;
const markDirty = (): void => {
  if (dirty) return;
  dirty = true;
  setStatus('有未保存的修改', 'dirty');
};

/** 权重占比条：idle/turn/move 按比例分宽，剩余（或超支后为 0）归 action。 */
function updateWeightBar(): void {
  const raw = {
    idle: Number(numInput('wIdle').value),
    turn: Number(numInput('wTurn').value),
    move: Number(numInput('wMove').value),
  };
  const valid = Object.values(raw).every((n) => Number.isFinite(n) && n >= 0);
  const vals = valid ? raw : { idle: 62, turn: 10, move: 8 };
  const action = Math.max(0, 100 - vals.idle - vals.turn - vals.move);
  const total = vals.idle + vals.turn + vals.move + action || 1;
  const segs: [string, number][] = [
    ['idle', vals.idle],
    ['turn', vals.turn],
    ['move', vals.move],
    ['action', action],
  ];
  for (const [key, v] of segs) {
    $(`bar-${key}`).style.flexGrow = String(v / total);
  }
  $('weightLegend').textContent = `待机 ${vals.idle}% · 转身 ${vals.turn}% · 走两步 ${vals.move}% · 小动作 ${action}%`;
}

function fillForm(data: SettingsData): void {
  const c = data.config;
  numInput('scale').value = String(c.pet.scale);
  numInput('scaleRange').value = String(c.pet.scale);
  $<HTMLSelectElement>('corner').value = c.pet.position.corner;
  numInput('marginX').value = String(c.pet.position.marginX);
  numInput('marginY').value = String(c.pet.position.marginY);
  boolInput('persistPosition').checked = c.pet.persistPosition;
  boolInput('tokenSpeedEnabled').checked = c.tokenSpeed.enabled;

  const p = c.physics;
  numInput('gravity').value = String(p.gravity);
  numInput('restitution').value = String(p.restitution);
  numInput('groundFriction').value = String(p.groundFriction);
  numInput('throwPower').value = String(p.throwPower);
  boolInput('ceilingBounce').checked = p.ceilingBounce === true;

  numInput('wIdle').value = String(c.animationWeights.idle);
  numInput('wTurn').value = String(c.animationWeights.turn);
  numInput('wMove').value = String(c.animationWeights.move);
  updateWeightBar();

  for (const s of TEXT_STATES) textDraft[s] = (c.workStatusTexts[s] ?? []).join('\n');
  // 只换内容与句数徽标，保持用户停留的档位（保存/恢复默认后的重新回填不该跳档）
  applyStateToDom();

  numInput('zcodeExe').value = c.zcodeExe ?? '';
  $('meta').textContent = `配置文件：${data.userFile}${data.hasUserFile ? '' : '（尚未创建，保存后生成）'}
动画池（animations 段）在配置文件里手改，保存设置不会动它；
用户素材在「动画与形象」分区管理（导入/删除/换形象），保存设置不会动它。`;
  dirty = false; // 回填走程序赋值不触发 input，这里显式复位未保存标记

  // 头像：主进程按素材存在性给出 URL（GLM 优先、鱼回落），都加载失败才用 emoji
  const avatar = $<HTMLImageElement>('avatar');
  const fallback = $('avatarFallback');
  avatar.removeAttribute('src');
  avatar.hidden = true;
  fallback.hidden = false;
  if (data.iconUrl) {
    avatar.hidden = false;
    fallback.hidden = true;
    avatar.onerror = () => {
      avatar.hidden = true;
      fallback.hidden = false;
    };
    avatar.src = data.iconUrl;
  }
}

/** 表单 → 配置 patch（结构与其对应配置段一致；空文案行剔除，空档视为非法让主进程拒绝）。 */
function collectPatch(): Record<string, unknown> {
  const workStatusTexts: Record<string, string[]> = {};
  for (const s of TEXT_STATES) workStatusTexts[s] = nonEmptyLines(textDraft[s]);

  return {
    pet: {
      scale: Number(numInput('scale').value),
      position: {
        corner: $<HTMLSelectElement>('corner').value,
        marginX: Number(numInput('marginX').value),
        marginY: Number(numInput('marginY').value),
      },
      persistPosition: boolInput('persistPosition').checked,
    },
    tokenSpeed: {
      enabled: boolInput('tokenSpeedEnabled').checked,
    },
    physics: {
      gravity: Number(numInput('gravity').value),
      restitution: Number(numInput('restitution').value),
      groundFriction: Number(numInput('groundFriction').value),
      ceilingBounce: boolInput('ceilingBounce').checked,
      throwPower: Number(numInput('throwPower').value),
    },
    animationWeights: {
      idle: Number(numInput('wIdle').value),
      turn: Number(numInput('wTurn').value),
      move: Number(numInput('wMove').value),
    },
    workStatusTexts,
    zcodeExe: numInput('zcodeExe').value.trim(),
  };
}

// ---------- 状态文案页（主从布局：档位列表 + 共享编辑框） ----------
// 旧版 7 个小 textarea 挤双列（每个 ~234×50），改成一屏只编辑一档：
// 草稿全程存模型、input 实时写回，切换档位只换显示，collectPatch 只读草稿。

/** 草稿模型：每档当前编辑文本（fillForm 回填自配置，input 期间实时更新）。 */
const textDraft: Record<TextState, string> = {
  idle: '',
  thinking: '',
  working: '',
  result: '',
  waiting: '',
  error: '',
  done: '',
};
/** 当前编辑的档（fillForm 重新回填时保持不变）。 */
let activeState: TextState = 'idle';

/** 文案拆行：去首尾空白、剔空行（收集与句数徽标同一口径）。 */
const nonEmptyLines = (v: string): string[] =>
  v
    .split('\n')
    .map((l) => l.trim())
    .filter((l) => l.length > 0);

/** 把当前档草稿、档位高亮与句数徽标刷到 DOM（回填 / 切档共用）。 */
function applyStateToDom(): void {
  $<HTMLTextAreaElement>('t-state').value = textDraft[activeState];
  $('stateLabel').textContent = STATE_LABELS[activeState];
  for (const s of TEXT_STATES) {
    $(`s-${s}`).classList.toggle('is-active', s === activeState);
    $(`s-${s}-count`).textContent = stateCountText(textDraft[s]);
  }
}

/** 句数徽标文案：空档标「空」（空档保存会被主进程拒，徽标就是预警）。 */
const stateCountText = (v: string): string => {
  const n = nonEmptyLines(v).length;
  return n > 0 ? `${n} 句` : '空';
};

function selectState(s: TextState): void {
  if (s === activeState) return;
  activeState = s;
  applyStateToDom();
  $('t-state').focus();
}

// 档位列表一次性构建（按钮 id：s-<state>；句数徽标 id：s-<state>-count）
{
  const list = $('stateList');
  for (const s of TEXT_STATES) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.id = `s-${s}`;
    btn.className = 'state-item';
    const label = document.createElement('span');
    label.textContent = STATE_LABELS[s];
    const count = document.createElement('span');
    count.id = `s-${s}-count`;
    count.className = 'count';
    btn.append(label, count);
    btn.addEventListener('click', () => selectState(s));
    list.appendChild(btn);
  }
  applyStateToDom(); // 数据未到前的首帧：高亮首档、徽标全「空」
}

// 编辑即写回草稿并即时刷新句数徽标（「有未保存的修改」走 main 上已挂的委托 input 监听）
$('t-state').addEventListener('input', () => {
  const v = $<HTMLTextAreaElement>('t-state').value;
  textDraft[activeState] = v;
  $(`s-${activeState}-count`).textContent = stateCountText(v);
});

void window.petBridge.getSettings().then(
  (data) => fillForm(data),
  (err) => setStatus(`读取配置失败：${String(err)}`, 'err'),
);

// ---------- 纯前端联动（不发 IPC） ----------

// 分区导航：切按钮高亮 + 切面板显示（所有输入常驻 DOM，保存时无视可见性全量收集）
document.querySelectorAll<HTMLButtonElement>('.nav-item').forEach((btn) => {
  btn.addEventListener('click', () => {
    document.querySelector('.nav-item.is-active')?.classList.remove('is-active');
    document.querySelector('.pane.is-active')?.classList.remove('is-active');
    btn.classList.add('is-active');
    $(`pane-${btn.dataset.pane}`).classList.add('is-active');
  });
});

// 任何表单改动 → 底部提示「有未保存的修改」（checkbox/select 走 change，文本走 input）
document.querySelector('main')?.addEventListener('input', markDirty);
document.querySelector('main')?.addEventListener('change', markDirty);

// 尺寸：滑杆 ↔ 数值框双向同步（联动期间挂 guard 防回环）
let syncingScale = false;
const syncScale = (from: 'range' | 'number') => {
  if (syncingScale) return;
  syncingScale = true;
  const v = Number(numInput(from === 'range' ? 'scaleRange' : 'scale').value);
  if (Number.isFinite(v)) {
    numInput(from === 'range' ? 'scale' : 'scaleRange').value = String(v);
  }
  syncingScale = false;
};
numInput('scaleRange').addEventListener('input', () => syncScale('range'));
numInput('scale').addEventListener('input', () => syncScale('number'));

// 权重三个输入任一变化 → 刷新占比条
for (const id of ['wIdle', 'wTurn', 'wMove']) {
  numInput(id).addEventListener('input', updateWeightBar);
}

$('save').addEventListener('click', () => {
  setStatus('保存中…');
  void window.petBridge
    .saveSettings(collectPatch())
    .then(async (r) => {
      if (r.ok) {
        // 重新回填：清掉未保存标记，也把落盘后的实际生效值显出
        fillForm(await window.petBridge.getSettings());
        setStatus('已保存，桌宠即时生效', 'ok');
      } else {
        setStatus(r.error, 'err');
      }
    })
    .catch((err: unknown) => setStatus(`保存失败：${String(err)}`, 'err'));
});

$('reset').addEventListener('click', () => {
  if (!window.confirm('恢复默认将删除用户层配置文件（config.jsonc，含手改的动画池等高级字段）。确定？')) return;
  void window.petBridge.resetSettings().then(
    async () => {
      fillForm(await window.petBridge.getSettings());
      // 恢复默认把 assetPack 也清了（形象回落内置），清单跟着刷
      refreshAssets();
      setStatus('已恢复默认', 'ok');
    },
    (err) => setStatus(`恢复失败：${String(err)}`, 'err'),
  );
});

$('reveal').addEventListener('click', () => {
  void window.petBridge.revealConfig();
});

// ---------- 动画与形象（5.4） ----------
// 本分区全是「立即生效」操作：导入/删除/切换形象/预览都不走底部「保存」——
// 换形象要的是点了立刻看到桌宠变化，混进保存表单反而让人犹豫。配置里的
// assetPack 由这里独占管理（主进程 assets:set-pack 直接落盘 + 推送）。

/** assets:list 的返回类型（从全局桥推导，不本地重复声明）。 */
type Inventory = Awaited<ReturnType<Window['petBridge']['listAssets']>>;
type AssetItemView = Inventory['items'][number];

/** 来源 → 徽标文案（覆盖内置时追加「·替换」）。 */
const SOURCE_LABEL: Record<AssetItemView['source'], string> = {
  builtin: '内置',
  loose: '散装',
  pack: '套件',
};

/** 拉最新清单并重绘（初始加载、每次导入/删除/切换后调用）。 */
const refreshAssets = (): void => {
  void window.petBridge.listAssets().then(
    (inv) => renderAssets(inv),
    (err) => setStatus(`读取动画清单失败：${String(err)}`, 'err'),
  );
};

function renderAssets(inv: Inventory): void {
  // 当前形象下拉：内置 + 套件（带动作数）；配置指向的目录已删时也列出并标注，
  // 让用户看得见「悬空」而不是下拉莫名跳回内置
  const sel = $<HTMLSelectElement>('assetPackSel');
  const current = inv.activePack;
  sel.innerHTML = '';
  const opt = (value: string, label: string) => {
    const o = document.createElement('option');
    o.value = value;
    o.textContent = label;
    sel.appendChild(o);
  };
  opt('', '内置（GLM 女仆）');
  for (const p of inv.packs) opt(p.name, `${p.name}（${p.count} 个动作）`);
  if (current && !inv.packs.some((p) => p.name === current)) opt(current, `${current}（目录不存在）`);
  sel.value = current;

  const grid = $('assetGrid');
  grid.innerHTML = '';
  for (const item of inv.items) grid.appendChild(assetCard(item, current));
}

/** 清单里的一张卡：名字（中文名 + 文件名）、来源徽标、预览/删除按钮。 */
function assetCard(item: AssetItemView, activePack: string): HTMLElement {
  const card = document.createElement('div');
  card.className = 'asset-item';

  const name = document.createElement('div');
  name.className = 'asset-name';
  name.textContent = item.label ?? item.anim;
  if (item.label && item.label !== item.anim) {
    const sub = document.createElement('span');
    sub.className = 'asset-sub';
    sub.textContent = item.anim;
    name.appendChild(sub);
  }

  const badge = document.createElement('span');
  badge.className = `asset-badge is-${item.source}${item.override ? ' is-override' : ''}`;
  badge.textContent = item.override ? `${SOURCE_LABEL[item.source]}·替换` : SOURCE_LABEL[item.source];

  const actions = document.createElement('div');
  actions.className = 'asset-actions';
  const play = document.createElement('button');
  play.type = 'button';
  play.textContent = '▶ 预览';
  play.addEventListener('click', () => {
    void window.petBridge.previewAnim(item.anim).then((r) => {
      if (!r.ok) setStatus(r.error, 'err');
    });
  });
  actions.appendChild(play);
  // 内置素材不是文件管理对象（没有用户文件可删），只有用户素材（散装/套件）给删除；
  // source 提成 const 让判窄能带进回调（属性判窄不进闭包）
  const source = item.source;
  if (source !== 'builtin') {
    const del = document.createElement('button');
    del.type = 'button';
    del.className = 'is-danger';
    del.textContent = '删除';
    del.addEventListener('click', () => {
      const shown = item.label ?? item.anim;
      const extra = item.override ? '同名内置动作会恢复生效。' : '';
      if (!window.confirm(`删除动画「${shown}」的用户素材？${extra}`)) return;
      const pack = source === 'pack' ? activePack : undefined;
      void window.petBridge.deleteAssetAnim(source, item.anim, pack).then((r) => {
        if (!r.ok) {
          setStatus(r.error, 'err');
          return;
        }
        setStatus(`已删除「${shown}」`, 'ok');
        refreshAssets();
      });
    });
    actions.appendChild(del);
  }

  card.append(name, badge, actions);
  return card;
}

// 当前形象切换：立即生效（不经「保存」），失败时把下拉拨回当前值
$('assetPackSel').addEventListener('change', () => {
  const sel = $<HTMLSelectElement>('assetPackSel');
  const next = sel.value;
  setStatus('切换形象…');
  void window.petBridge.applyAssetPack(next).then(
    (r) => {
      if (!r.ok) {
        setStatus(r.error, 'err');
        refreshAssets();
        return;
      }
      setStatus(next ? `已切换到「${next}」` : '已切回内置形象', 'ok');
      refreshAssets();
    },
    (err) => {
      setStatus(`切换失败：${String(err)}`, 'err');
      refreshAssets();
    },
  );
});

$('importAnimsBtn').addEventListener('click', () => {
  setStatus('选择动画文件…');
  void window.petBridge.importAnims().then(
    (r) => {
      if (r.imported + r.replaced === 0) {
        setStatus(r.skipped > 0 ? `没有可导入的 webm（跳过 ${r.skipped} 个）` : '已取消');
        return;
      }
      const replaced = r.replaced ? `（其中 ${r.replaced} 个覆盖同名）` : '';
      const skipped = r.skipped ? `，跳过 ${r.skipped} 个` : '';
      setStatus(`已导入 ${r.imported} 个动画${replaced}${skipped}`, 'ok');
      refreshAssets();
    },
    (err) => setStatus(`导入失败：${String(err)}`, 'err'),
  );
});

$('importPackBtn').addEventListener('click', () => {
  setStatus('选择套件文件夹…');
  void window.petBridge.importPack().then(
    (r) => {
      if (!r.ok) {
        setStatus(r.error, 'err');
        return;
      }
      if ('canceled' in r) {
        setStatus('已取消');
        return;
      }
      setStatus(`已导入并启用套件「${r.pack}」（${r.imported} 个动作）`, 'ok');
      refreshAssets();
    },
    (err) => setStatus(`导入失败：${String(err)}`, 'err'),
  );
});

$('deletePackBtn').addEventListener('click', () => {
  const name = $<HTMLSelectElement>('assetPackSel').value;
  if (!name) {
    setStatus('当前是内置形象；选择一个套件后再删除', 'err');
    return;
  }
  if (!window.confirm(`删除套件「${name}」的全部素材？删除后回落内置形象。`)) return;
  void window.petBridge.deleteAssetPack(name).then((r) => {
    if (!r.ok) {
      setStatus(r.error, 'err');
      return;
    }
    setStatus(`已删除套件「${name}」，回落内置形象`, 'ok');
    refreshAssets();
  });
});

refreshAssets();
