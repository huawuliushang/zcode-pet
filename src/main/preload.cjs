/**
 * preload 桥：只暴露窗口控制原语，不把 Node 能力泄漏给渲染层。
 *
 * 为什么需要它：渲染层要逐帧把宠物的位置告诉主进程（主进程据此移动窗口），
 * 还要翻转点击穿透。但渲染层不应该有 nodeIntegration。
 */
const { contextBridge, ipcRenderer } = require('electron');

/**
 * 首屏几何由主进程通过 --pet-geometry= 传进来（additionalArguments）。
 *
 * 为什么不在渲染端自己取：Electron 的 screen 模块**只在主进程可用**，
 * 渲染端（哪怕 nodeIntegration 开）也拿不到 display 列表。
 * 配置（--pet-config=）与运行时状态（--pet-state=）同理：渲染端不读盘，
 * 一切经主进程合并后下发；后续变更走 pet:reload 推送。
 */
const readBootArg = (prefix) => {
  const arg = process.argv.find((a) => a.startsWith(prefix));
  if (!arg) return null;
  try {
    return JSON.parse(decodeURIComponent(arg.slice(prefix.length)));
  } catch {
    return null;
  }
};

const initialGeometry = readBootArg('--pet-geometry=');
const initialConfig = readBootArg('--pet-config=');
const initialState = readBootArg('--pet-state=');

contextBridge.exposeInMainWorld('petBridge', {
  /** 首屏几何（主进程采集；运行期变化走 onDisplays）。 */
  getInitialGeometry() {
    return initialGeometry;
  },
  /** 首屏配置（主进程已合并用户层；变更走 onConfigChanged）。 */
  getInitialConfig() {
    return initialConfig;
  },
  /** 首屏运行时状态（上次位置与朝向，来自 state.json）。 */
  getInitialState() {
    return initialState;
  },
  /** 宠物包围盒移到指定屏幕坐标（DIP）。逐帧调用。 */
  setBounds(payload) {
    ipcRenderer.send('pet:set-bounds', payload);
  },
  /** 点击穿透翻转：光标进/出宠物身体命中区时上报。 */
  setInteractive(interactive) {
    ipcRenderer.send('pet:set-interactive', { interactive: !!interactive });
  },
  /**
   * 渲染端正在占用鼠标输入（拖拽中 / 菜单开着）。
   * 忙碌期间主进程的兜底通道绝不翻回穿透——否则会丢掉 pointerup。
   */
  setInputBusy(busy) {
    ipcRenderer.send('pet:input-busy', { busy: !!busy });
  },
  /** 上报朝向变化（主进程持久化到 state.json）。 */
  reportFacing(facing) {
    ipcRenderer.send('pet:facing', { facing });
  },
  /** 打开设置窗口（右键菜单入口；与托盘同一条路径）。 */
  openSettings() {
    ipcRenderer.send('pet:open-settings');
  },
  /** 订阅托盘菜单动作（play-anim 时第二个参数是动画名）。 */
  onTrayAction(cb) {
    ipcRenderer.on('pet:tray-action', (_e, payload) => cb(payload.action, payload.anim));
  },
  /** 订阅 ZCode hook 事件。 */
  onZcodeEvent(cb) {
    ipcRenderer.on('pet:zcode-event', (_e, payload) => cb(payload.event, payload.payload));
  },
  /** 订阅 tokens 速度样本（live = 工作中单次生成速度，final = 收工定格的轮汇总）。 */
  onTokenSpeed(cb) {
    ipcRenderer.on('pet:token-speed', (_e, sample) => cb(sample));
  },
  /** 订阅配置更新（设置页保存/恢复默认/托盘重载后全量推送）。 */
  onConfigChanged(cb) {
    ipcRenderer.on('pet:reload', (_e, config) => cb(config));
  },
  /** 上报状态快照（给 /state 端点查询）。 */
  reportStatus(snapshot) {
    ipcRenderer.send('pet:status', snapshot);
  },
  /** 隐藏窗口（右键菜单「隐藏我」；托盘的显隐仍然可用）。 */
  hide() {
    ipcRenderer.send('pet:hide');
  },
  /** 订阅动作点播（来自 /pet 斜命令；label 是主进程给的显示名，预览气泡用）。 */
  onAct(cb) {
    ipcRenderer.on('pet:act', (_e, payload) => cb(payload.action, payload.label));
  },
  /** 拉当前用户动画名列表（「换个动作」目录数据源；变更走 onUserAnimsChanged）。 */
  getUserAnims() {
    return ipcRenderer.invoke('pet:get-user-anims');
  },
  /** 订阅用户动画列表更新（主进程重扫后推送；初始值用 getUserAnims 拉）。 */
  onUserAnimsChanged(cb) {
    ipcRenderer.on('pet:user-anims', (_e, anims) => cb(anims));
  },
  /** 订阅显示器几何更新。 */
  onDisplays(cb) {
    ipcRenderer.on('pet:displays', (_e, geo) => cb(geo));
  },
  // ---------- 设置页专用（普通窗口，同一份 preload） ----------
  /** 拉当前生效配置与用户层文件路径。 */
  getSettings() {
    return ipcRenderer.invoke('settings:get');
  },
  /** 保存设置（白名单字段；非法返回 { ok: false, error }）。 */
  saveSettings(patch) {
    return ipcRenderer.invoke('settings:save', patch);
  },
  /** 恢复默认（删除用户层 config.jsonc）。 */
  resetSettings() {
    return ipcRenderer.invoke('settings:reset');
  },
  /** 打开配置文件所在位置。 */
  revealConfig() {
    return ipcRenderer.invoke('settings:reveal');
  },
  // ---------- 设置页「动画与形象」 ----------
  /** 拉动画清单与套件列表（当前形象下拉 + 动作网格的数据源）。 */
  listAssets() {
    return ipcRenderer.invoke('assets:list');
  },
  /** 文件选择器导入散装动画（可多选，同名覆盖），成功即生效。 */
  importAnims() {
    return ipcRenderer.invoke('assets:import-anims');
  },
  /** 文件夹选择器导入形象套件，导入即启用（assetPack 随之切换）。 */
  importPack() {
    return ipcRenderer.invoke('assets:import-pack');
  },
  /** 切换当前形象（空串 = 内置）。立即生效，不走「保存」表单。 */
  applyAssetPack(pack) {
    return ipcRenderer.invoke('assets:set-pack', pack);
  },
  /** 删除一个用户素材（source = loose/pack；pack 需给套件名）。 */
  deleteAssetAnim(source, anim, pack) {
    return ipcRenderer.invoke('assets:delete-anim', { source, anim, pack });
  },
  /** 删除整套套件（删的是当前形象时回落内置）。 */
  deleteAssetPack(pack) {
    return ipcRenderer.invoke('assets:delete-pack', pack);
  },
  /** 让桌宠当场播一段动画（清单「预览」按钮）。 */
  previewAnim(anim) {
    return ipcRenderer.invoke('assets:preview', anim);
  },
});
