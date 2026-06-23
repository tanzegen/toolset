// 共享主密码保险箱的前端封装：SSH 与 GitLab 等工具共用同一把主密码、同一解锁会话。
// 后端命令当前仍沿用 ssh_vault_* 命名（见后端 tasks 说明），此处以中立名暴露给各工具。

import { invoke } from "@tauri-apps/api/core";

export interface VaultStatus {
  hasMaster: boolean;
  unlocked: boolean;
}

export const vault = {
  status: () => invoke<VaultStatus>("ssh_vault_status"),
  setMaster: (password: string) => invoke<void>("ssh_vault_set_master", { password }),
  unlock: (password: string) => invoke<boolean>("ssh_vault_unlock", { password }),
  lock: () => invoke<void>("ssh_vault_lock"),
  reset: (newPassword: string) => invoke<void>("ssh_vault_reset", { newPassword }),
};
