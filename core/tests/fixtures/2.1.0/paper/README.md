# Paper Fill v3 離線樣本

- 來源：`https://fill.papermc.io/v3/projects/paper`、`.../versions/<版本>`、`.../versions/<版本>/builds`
- 查證日期：2026-12-02（Asia/Taipei）
- 保留官方 schema 必要欄位：`version.id`、`version.support.status`、`version.java.version.minimum`、
  build 的 `id`、`channel`、`downloads["server:default"]`（`name`、`checksums.sha256`、`size`、`url`）。
- 刪去內容：commit 訊息、推薦 JVM 參數只留兩筆、build 清單只留前兩個 STABLE 與一個非 STABLE。
- 查證當下：1.20.4 最低 Java 17（UNSUPPORTED）、1.21.11 為 21（UNSUPPORTED）、26.3 為 25（SUPPORTED）；
  `26.3-rc-3` 只有 ALPHA build。這些只是樣本，程式不得寫死。
- 不含任何 JAR 本體；測試不連網。
