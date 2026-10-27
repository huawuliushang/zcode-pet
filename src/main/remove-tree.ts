/**
 * 递归删除目录树（post-order 手工遍历，异步版）。
 *
 * 为什么不用 fs.rm / fs.rmSync：真机踩坑（Windows 11 + 中文用户名 + Node 24.12）——
 *   `C:\Users\<非 ASCII 用户名>\.zcode\...` 这类路径上，rmSync（递归与非递归、
 *   单文件也一样）和 rmdirSync({recursive:true}) 会**静默什么都不删**：不抛错、正常
 *   返回，目标原封不动。而 unlinkSync / readdirSync / 普通 rmdirSync 在同一路径上
 *   全部正常。假成功比抛错恶劣得多——调用方会记日志说"已清理"，实际一字节都没省，
 *   缓存越积越多还查不到原因。所以这里只用已验证可靠的原语自己实现后序遍历：
 *   先递归清空子目录，再删文件，最后自底向上 rmdir。
 *
 * 重试语义：杀软/索引器会瞬时占用文件导致 unlink/rmdir 抛 EBUSY/EPERM，按
 * maxRetries × retryDelayMs 重试；耗尽后把错误抛给调用方记录（下次启动再清）。
 * ENOENT 一律按"已经是想要的结果"处理（并发清理/大小写差异都算达成目标）。
 */
import { readdir, rmdir, unlink } from 'node:fs/promises';
import { join } from 'node:path';

export type RemoveTreeOptions = {
  /** 单个 unlink/rmdir 的最大重试次数（不含首次）。默认 3。 */
  maxRetries?: number;
  /** 每次重试前的等待毫秒数。默认 200。 */
  retryDelayMs?: number;
};

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

const errno = (err: unknown): string => (err as NodeJS.ErrnoException).code ?? '';

/** 跑一次删除原语；ENOENT 视为成功，其余错误重试到耗尽再抛。 */
const withRetries = async (op: () => Promise<void>, maxRetries: number, retryDelayMs: number): Promise<void> => {
  for (let attempt = 0; ; attempt += 1) {
    try {
      await op();
      return;
    } catch (err) {
      if (errno(err) === 'ENOENT') return;
      if (attempt >= maxRetries) throw err;
      await sleep(retryDelayMs);
    }
  }
};

/**
 * 递归删除 target 整棵目录树；target 不存在时直接返回（幂等）。
 * 目录里的符号链接/联接按链接本身删除，不跟进树外。
 */
export async function removeTree(target: string, options: RemoveTreeOptions = {}): Promise<void> {
  const maxRetries = options.maxRetries ?? 3;
  const retryDelayMs = options.retryDelayMs ?? 200;

  let entries;
  try {
    entries = await readdir(target, { withFileTypes: true });
  } catch (err) {
    if (errno(err) === 'ENOENT') return;
    throw err;
  }

  for (const entry of entries) {
    const child = join(target, entry.name);
    if (entry.isDirectory()) {
      await removeTree(child, options);
    } else {
      await withRetries(() => unlink(child), maxRetries, retryDelayMs);
    }
  }
  await withRetries(() => rmdir(target), maxRetries, retryDelayMs);
}
