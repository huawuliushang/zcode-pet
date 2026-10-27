/**
 * 桌宠生命周期：把独立 Electron 进程绑到 ZCode 宿主上。
 *
 * 为什么需要这层：
 *   ZCode 的插件体系没有 UI 注入槽，桌宠只能作为独立进程跑。但"独立"不等于
 *   "永久驻留"——用户关掉 ZCode 后，桌宠应该跟着退出，否则桌面上会留下一个
 *   没人管的 Electron 进程。插件拉起桌宠时设置 `ZCODE_PET_BOUND_TO_ZCODE=1`，
 *   主进程用这里的纯函数解析 `tasklist` 输出，找到 ZCode 主进程并定期探活。
 *
 * 这里只放可单测的纯逻辑；真正的 `tasklist` 调用和 `app.quit()` 在
 * `src/main/index.ts` 里。解析器必须容忍这些真实输出：
 *   - 正常 CSV 行：`"ZCode.exe","1234","Console","1","123,456 K"`
 *   - 没有匹配进程时 tasklist 会打印本地化的 `INFO: No tasks...`
 *   - Electron 的 helper 进程也叫 `ZCode.exe`（带 `--type=`），它们和主进程
 *     同生共死，所以取最小 PID 就够；即使绑到 helper，helper 退出后看守逻辑
 *     会重新扫描并改绑，行为会自愈。
 */

/** 从环境变量里解析一个正整数 PID；非法值返回 null。 */
export const parsePid = (value: string | undefined): number | null => {
  if (!value) return null;
  const pid = Number.parseInt(value, 10);
  return Number.isInteger(pid) && pid > 0 ? pid : null;
};

/**
 * 从 `tasklist /FO CSV /NH` 的输出里挑一个 ZCode.exe 的 PID。
 * 取最小的 PID：主进程先于 helper 启动；即使选到 helper，同生共死 + 自动改绑
 * 也能保证"ZCode 全退 → 桌宠退出"。
 */
export const pickZCodePid = (csv: string): number | null => {
  let best: number | null = null;

  for (const line of csv.split(/\r?\n/u)) {
    // CSV 字段都带双引号；只看前两列（映像名、PID）
    const quoted = line.match(/"([^"]*)"/gu);
    if (!quoted || quoted.length < 2) continue;

    const image = quoted[0].slice(1, -1).trim().toLowerCase();
    if (image !== 'zcode.exe') continue;

    const pidText = quoted[1].slice(1, -1).trim();
    if (!/^\d+$/u.test(pidText)) continue;

    const pid = Number.parseInt(pidText, 10);
    if (pid <= 0) continue;
    if (best === null || pid < best) best = pid;
  }

  return best;
};
