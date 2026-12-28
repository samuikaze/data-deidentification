# deid

<!-- markdownlint-disable MD028 -->
<!-- markdownlint-disable MD033 -->

[English](../README.md) | 繁體中文

離線的資料去識別化工具：依字詞轉換表替換文字檔中的敏感字詞，並可依逆向
轉換檔還原。

## 建置

需要 Rust stable 工具鏈。

```bash
cargo build --release
cargo test
```

## macOS 應用程式

在 macOS 雙擊一般執行檔會用終端機開啟，請改為打包成應用程式：

```bash
./scripts/bundle-macos.sh
open target/release/DEID.app
```

應用程式的設定存在 `~/Library/Application Support/deid/`。目前只做臨時簽章，
其他 Mac 會阻擋開啟，要發給他人需用開發者憑證簽章並公證。

要移除安裝在 `/Applications` 或 `~/Applications` 的程式，請先結束程式再執行下列
腳本。加上 `--purge` 會一併刪除設定檔，命令列工具也使用同一份設定。

```bash
./scripts/uninstall-macos.sh
```

## 容器

映像只含命令列工具，Podman 與 Docker 皆可使用。將資料夾掛載到 `/work`，指令
中使用相對路徑。

```bash
podman build -t deid-cli .
podman run --rm -it --network none -v "$PWD:/work" deid-cli \
  convert ./project --table words.csv --map job.deidmap --output out
```

需要繁體中文時加上 `--lang zh-TW`，日誌要用台灣時間加上
`-e TZ=Asia/Taipei`。在 Linux 上加 `-u "$(id -u):$(id -g)"`，輸出檔案才屬於
自己。掛載 Windows 資料夾時不要加 `-u`，該環境下變更檔案權限會失敗。

## 發布

發布內容取自 `target/release/`：

- `deid`（Windows 為 `deid.exe`），圖形介面
- `deid-cli`（Windows 為 `deid-cli.exe`），命令列工具
- `lang/` 資料夾

兩個執行檔可以只發布其中一個，但旁邊要有 `lang/`。

## 語言

將 `lang/en.toml` 複製為 `lang/<語言代碼>.toml`，翻譯 `name` 與各則訊息後放在
執行檔旁即可，不需重新編譯。`{...}` 是代入欄位，翻譯時須保留。

若內嵌字型缺少該語言的字元，將字型檔放入 `lang/`，並在語言檔開頭加上
`font = "字型檔名"`。

## 設定

第一次啟動時在執行檔旁建立 `config.toml`。該資料夾無法寫入時，改存到使用者
目錄：

- Windows `%APPDATA%\deid\config.toml`
- macOS `~/Library/Application Support/deid/config.toml`
- Linux `$XDG_CONFIG_HOME/deid/config.toml`，或 `~/.config/deid/config.toml`

使用者目錄的檔案優先，因此執行檔旁的唯讀 `config.toml` 可作為部署預設值。
選項視窗會顯示目前使用的檔案，也可以移除設定檔；命令列使用
`deid-cli remove-config --yes`。`language` 預設為 `auto`（跟隨系統
語言），`show_log` 決定是否顯示日誌。兩者都可在圖形介面的選項視窗變更，按
「確定」後寫入；命令列可用 `--lang` 與 `--log` 單次指定。

## 使用

圖形介面請執行 `deid`。命令列範例：

```bash
deid-cli preview ./project --table words.csv --plan plan.csv
deid-cli convert ./project --table words.csv --map ./job.deidmap --output ./out
deid-cli apply plan.csv ./project --table words.csv \
  --map ./job.deidmap --output ./out
deid-cli restore ./out --map ./job.deidmap --output ./restored
```

字詞轉換表為 CSV，`mode` 可為 `literal`、`ignore-case`、`regex`、`ip`，空白代表
`literal`。`ip` 只比對完整的 IPv4 或 IPv6 位址，`10.0.0.1` 不會比對到
`10.0.0.12` 的一部分：

```csv
original,replacement,mode
測試公司,XX 公司,
(\d{4})-\d{3}-\d{3},$1-***-***,regex
```

加上 `-q` 或 `--quiet` 不顯示進度與摘要，錯誤訊息照常輸出，結束代碼不變。
明確指定 `--log` 時仍會輸出日誌。

完整參數請執行 `deid-cli <子命令> --help`。

## IP 位址

圖形介面在「IP 位址」區塊掃描後，勾選要去識別化的位址。命令列使用
`scan-ip` 產生字詞轉換表，每個位址一列 `ip` 規則。刪除不想處理的資料列，
再用該表轉換：

```bash
deid-cli scan-ip ./project --table words.csv --output rules.csv
deid-cli convert ./project --table rules.csv --map ./job.deidmap --output ./out
```

`--table` 可省略，用來把既有規則一併寫入新表。本機、未指定與子網路遮罩位址
只列出、不寫入。建議的替換值取自保留給文件範例的網段。這份表含原始位址，
請勿與轉換結果一起交付。

## 注意事項

- 逆向轉換檔、命中清單、作業報告與備份都含有敏感內容，請勿與轉換結果一起
  交付。
- 單一命中不可跨行。

## 第三方素材

內嵌字型 Noto Sans TC 依
[SIL Open Font License 1.1](../crates/deid-gui/assets/OFL.txt) 授權。
