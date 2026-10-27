/**
 * 黑匣子日志：把主进程的 console.warn / console.error 落盘。
 *
 * 为什么需要：桌宠通常被插件以 detached + stdio 'ignore' 拉起，console 上打的
 * 一切根本没人看见——「桌宠为什么没出来 / 为什么不动 / 画面怎么冻结」这类
 * 问题拿不到第一现场。借鉴 zcode-fox-widget 的 overlay-debug.log 方案：常开、
 * 启动时超 5MB 轮转成 .1，设 ZCODE_PET_LOG=0 显式关闭。
 *
 * 只劫持 warn/error 两档（桌宠的正常路径不打日志），所有写盘都包在 try 里：
 * 取证手段绝不能反过来影响桌宠运行。刻意不碰 uncaughtException——挂监听器
 * 会改变进程崩溃语义（默认的「崩溃退出」会被吞掉），风险大于收益。
 */
import { appendFileSync, mkdirSync, renameSync, rmSync, statSync } from 'node:fs';
import { dirname } from 'node:path';
import { format } from 'node:util';

const MAX_BYTES = 5 * 1024 * 1024;

/** 安装落盘劫持。幂等性不保证（重复调用会叠加一层转发），只在启动时调一次。 */
export function initBlackbox(logFile: string): void {
  if (process.env.ZCODE_PET_LOG === '0') return;

  try {
    mkdirSync(dirname(logFile), { recursive: true });
    // 轮转只看启动时的大小：warn/error 是低频路径，常态远写不到 5MB；
    // 真有异常刷屏，重启一次就会被轮走，不值得为它加常驻计数。
    if (statSync(logFile).size > MAX_BYTES) {
      rmSync(logFile + '.1', { force: true });
      renameSync(logFile, logFile + '.1');
    }
  } catch {
    /* 首次运行文件不存在，或目录不可写——都不影响后面的 append 尝试 */
  }

  const origWarn = console.warn.bind(console);
  const origError = console.error.bind(console);
  const emit = (level: string, args: unknown[]): void => {
    let line: string;
    try {
      line = new Date().toISOString() + ' [' + level + '] ' + format(...args) + '\n';
    } catch {
      return; // format 抛错（如循环引用）就放弃这一条，别影响原调用
    }
    try {
      appendFileSync(logFile, line);
    } catch {
      /* 磁盘满 / 权限等：静默 */
    }
  };
  console.warn = (...args: unknown[]) => {
    emit('warn', args);
    origWarn(...args);
  };
  console.error = (...args: unknown[]) => {
    emit('error', args);
    origError(...args);
  };
}
