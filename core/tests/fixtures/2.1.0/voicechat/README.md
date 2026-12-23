# Simple Voice Chat（Modrinth 專案 `9eGKb6K1`）離線樣本

- 來源：`https://api.modrinth.com/v2/project/9eGKb6K1`、
  `https://api.modrinth.com/v2/project/9eGKb6K1/version?game_versions=["1.21.1"]&include_changelog=false`
- 查證日期：2026-12-03（Asia/Taipei），共 224 筆 1.21.1 相關版本，這裡只留 2.6.20–2.6.27 的
  bukkit／fabric 各版、一筆 neoforge 與一筆 velocity（驗證篩選）。
- 保留欄位：`id`、`project_id`、`version_number`、`version_type`、`status`、`loaders`、`game_versions`、
  `date_published`、`dependencies`、`files[]`（`filename`、`url`、`hashes.sha1`、`hashes.sha512`、`size`、`primary`）。
  bukkit／velocity 的 `game_versions` 原本從 1.12 列到最新，這裡只留 1.20.6／1.21／1.21.1／1.21.4。
- 查證當下：伺服器端（bukkit，loaders 含 paper）最新正式版 2.6.25，玩家端 fabric 最新正式版 2.6.22，
  bukkit 沒有 2.6.22；fabric 2.6.23 以後是 beta。兩端共同正式版最高 2.6.21。fabric 版目前沒有必要相依（全是 optional）。
- `version_number` 格式：`bukkit-<SVC版>`、`fabric-<MC版>-<SVC版>`；程式從這個欄位正規化 SVC 版號，不看下載檔名。
- 專案授權 `LicenseRef-All-Rights-Reserved`：平台只記下載連結與雜湊，不打包、不提交任何 JAR。
- 2026-12-24 補上 `hashes.sha512`：取自同一個官方 API，17 個檔案的 `sha1` 與 `size` 都和當時相同。
- 不含任何 JAR 本體；測試不連網。
