# Linux対応

macOSとWindowsが正式サポートで、Linuxは実験的サポートとする。Linux実機がなく、検証は仮想環境上のRosetta経由に限られるため、実機や他のデスクトップ環境での挙動は保証しない。READMEのスペック記載（バイナリサイズ、メモリ消費）もmacOS／Windowsの実測のみを示す。

## 検証環境

UTM上のDebian 13（ARM64、最小GNOME）で、Rosettaにより配布物のx86_64バイナリを動かす。構築手順は次の通り。

1. UTMをインストールし、Debian 13 ARM64 netinst ISOを用意する。
2. UTMで「Virtualize」→「Linux」を選び、Use Apple VirtualizationとEnable Rosettaを有効化する。メモリ2GB、ディスク16GB程度。共有フォルダを設定すると曲ファイルやスクリーンショットの受け渡しが楽になる。
3. Debianインストールではrootパスワードを空欄にし（一般ユーザーにsudoが付く）、ソフトウェア選択ではデスクトップ環境を外して標準システムユーティリティのみにする。
4. 初回起動後に最小GNOME等を入れて再起動する。

```bash
sudo apt update
sudo apt install gnome-core pipewire-audio xdg-desktop-portal-gtk fonts-dejavu-core spice-vdagent
sudo systemctl reboot
```

`spice-vdagent` はホストとのクリップボード共有に必要で、入れるとコマンドを貼り付けられる。GNOME Terminal内での貼り付けは `Ctrl+Shift+V`、コピーは `Ctrl+Shift+C`。

5. Rosettaを登録する。

```bash
sudo mkdir -p /media/rosetta
echo 'rosetta /media/rosetta virtiofs ro,nofail 0 0' | sudo tee -a /etc/fstab
sudo mount -a
sudo tee /etc/binfmt.d/rosetta.conf <<'EOF'
:rosetta:M::\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00\x3e\x00:\xff\xff\xff\xff\xff\xfe\xfe\x00\xff\xff\xff\xff\xff\xff\xff\xff\xfe\xff\xff\xff:/media/rosetta/rosetta:OCF
EOF
sudo systemctl restart systemd-binfmt
```

6. amd64のランタイムライブラリを入れる。直接リンクされるものに加え、ウィンドウ基盤が実行時に読み込むWayland／X11クライアント系と、PipeWire経由で音を出すためのALSAプラグインが必要になる。

```bash
sudo dpkg --add-architecture amd64
sudo apt update
sudo apt install libc6:amd64 libgcc-s1:amd64 libasound2t64:amd64 libdbus-1-3:amd64 libfontconfig1:amd64 libwayland-client0:amd64 libxkbcommon0:amd64 libxkbcommon-x11-0:amd64 libx11-6:amd64 libx11-xcb1:amd64 libxcb1:amd64 libxi6:amd64 libxcursor1:amd64 pipewire-alsa:amd64
```

7. 共有フォルダをマウントする（UTMの共有フォルダ名が `share` の場合）。

```bash
sudo mkdir -p /mnt/share
sudo mount -t virtiofs share /mnt/share
echo 'share /mnt/share virtiofs rw,nofail 0 0' | sudo tee -a /etc/fstab
```

配布物はGitHub ReleasesからVM内で取得するか、共有フォルダ経由で渡し、展開して `./loop-nest` で起動する。

## 確認済みと未確認

確認済み：

- ウィンドウ表示
- フォルダ／ファイル読み込みと曲登録
- メタデータと日本語表示
- 再生とシークバー
- 検索
- キーボード操作
- ドラッグ＆ドロップ
- ウィンドウ位置・サイズ復元
- ファイルダイアログ
- MPRIS（GNOMEのメディア欄への表示と操作。シークバーはない）
- アプリ名とアイコンの表示
- タッチパッドスクロール（ホストのMacBookハードウェア経由）

未確認：

- ネイティブx86_64実機
- GNOME以外のデスクトップ
- 分数スケーリング
- IME

メモリ消費はRosetta込みで再生中30〜35MB程度だったが、ネイティブでの値は不明。

## 設計判断

- X11バックエンドを既定にする（`DISPLAY` がある場合のみ。WaylandデスクトップではXWayland経由）。ウィンドウ基盤のWaylandバックエンドはファイルドロップ未対応で、Wayland自体もクライアントがウィンドウ位置を取得・設定できないため、ドロップと位置復元はX11でしか成立しない。代償として、分数スケーリングではぼやける可能性があり、ヘッダーはデスクトップのカラースキームに従ってボディとツートンになる。`DISPLAY` があっても接続できない環境ではフォールバックせず起動に失敗する。
- デスクトップエントリとアイコンを起動時に自己インストールする（`$XDG_DATA_HOME` 配下、なければ `~/.local/share/` 配下）。バイナリは任意の場所に置けるポータブル形式のため、エントリは実行中バイナリの絶対パスを指し、移動したら次回起動で更新される。Windowsのスタートメニューショートカットと同じ方式。アンインストール時にファイルが残る。
- ファイルダイアログは全プラットフォームで非同期にする。同期ダイアログはイベントループを止め、Linuxでは「応答がありません」と表示される。親ウィンドウを指定し、二重オープンはガードする。

## 既知の問題

- VMの音声経路が不安定で、秒間5〜6回のプチ音や、しばらく置くと無音になる現象がある。他の再生手段でも同様に起き、ストリームの状態も正常なため、アプリではなく仮想環境側（サウンドデバイス、ホスト連携）の問題と切り分け済み。実機での音声は未確認。
- Waylandへ直接つないだ場合、ヘッダーのタイトルが豆腐になる環境がある。タイトルバーフォントが存在せず、ラテン文字を持たないフォントへフォールバックするためで、アプリ側では直せない。X11経由では起きない。
- ヘッダーの色はボディと合わない。装飾を描く側のテーマ色が固定で、カスタム色を指定できないため。

## 再検証の手順

新しいビルドは、配布物と同じ形（バイナリ単体）でVMへ渡し、環境変数なしで起動して確認する。最低限の確認項目は次の通り。音声の不安定さは環境側の問題として切り分けて判断する。

- ドロップ
- 位置復元
- ダイアログ表示中の応答
- アプリ名とアイコン
- 再生
