#!/bin/sh
# 移除已安裝的 DEID.app，加上 --purge 會一併刪除設定檔
set -eu

purge=0
case "${1-}" in
    "") ;;
    --purge) purge=1 ;;
    *)
        echo "用法 $0 [--purge]" >&2
        exit 2
        ;;
esac

if pgrep -f 'DEID\.app/Contents/MacOS/deid' >/dev/null; then
    echo "DEID 正在執行中，請先結束程式" >&2
    exit 1
fi

found=0
for app in "/Applications/DEID.app" "$HOME/Applications/DEID.app"; do
    [ -d "$app" ] || continue
    # 只移除識別碼相符的程式，避免誤刪同名的其他軟體
    id=$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist" 2>/dev/null || true)
    if [ "$id" != "app.deid.gui" ]; then
        echo "略過 ${app}（識別碼不符）"
        continue
    fi
    rm -rf "$app"
    echo "已移除 $app"
    found=1
done
[ "$found" -eq 1 ] || echo "找不到已安裝的 DEID.app"

dir="$HOME/Library/Application Support/deid"
if [ -f "$dir/config.toml" ]; then
    if [ "$purge" -eq 1 ]; then
        rm "$dir/config.toml"
        rmdir "$dir" 2>/dev/null || true
        echo "已刪除設定檔"
    else
        echo "保留設定檔 $dir/config.toml"
    fi
fi
