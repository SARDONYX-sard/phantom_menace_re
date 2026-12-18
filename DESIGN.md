# phantom_menace_re：ISOからx86_64ネイティブへの静的再コンパイル設計案

2026-12-19 / Draft v2。v1（手書き再実装が最終目標）から、**ユーザーがISOを選ぶとローカルで再コンパイルし、Windows 11 x64向けネイティブコードとして実行する**方式へ方針を変更した。

ゲームデータのローカルパスはコミット対象外の`test_games.json`から読む（§3）。

## 1.目的

- Star Wars: Episode I – The Phantom Menace（1999）の日本語Windows PC版をWindows 11 x64で動かす。
- 想定する利用の流れ：
  1. `phantom_menace_re.exe`を起動し、正規所有のISO（またはCDドライブ）を選択する。
  2. ISOを同定する（ハッシュ照合）。未知の版なら警告を出す。
  3. ISO内の32bit x86コード（`WMAIN.EXE`と同梱DLL）を解析し、x86_64ネイティブコードへ再コンパイルしてキャッシュする。
  4. Rust製ランタイム（Win32 / DirectXのHLE実装）の上でゲームを実行する。2回目以降はキャッシュから即座に起動する。
- 再コンパイルはユーザーのマシン上で行う。配布するのは再コンパイラとランタイムだけで、原作コードとその変換結果は配布しない。
- 4K・ウルトラワイド、FPS上限の解除など、OpenPhantomが目玉にしている改善を主要な目標に含める（§5.7）。各改善は個別に切り替えられるようにし、全部切った「オリジナル」設定では元の挙動を再現する。
- 解析が進んだ関数は手書きRust実装に差し替えられるようにする（§5.5）。ただし全関数の手書き化は必須の目標にしない。
- Linux対応は将来の目標。PS1版、マルチプレイ、エディタは初期スコープ外。

## 2. ISOの調査結果（2026-12-19時点）

ISO 9660、ボリューム名`ThePhantomMenace`、作成日2000-05-27、739ファイル、674,928,640バイト、SHA-256 `c1dff306dc6261cdf12f5efd31b72cdfa01ec5b74b56162503bfa12d8466347f`。Jolietはなく、プライマリボリュームの名前に大文字小文字の混在や空白が含まれる（規格外。`Install/`、`THE PHANTOM MENACE.LNK`など）。全ファイルのハッシュは[manifest_tpm_pc_ja.json](docs/compatibility/manifest_tpm_pc_ja.json)にある。

|パス|内容|扱い|
|---|---|---|
| `GAMEDATA\BIN\WMAIN.EXE` |ゲーム本体（`LAUNCHER.INI`のGameEXEName）。PE32 i386、ベース0x400000、ビルド日時1999-06-12。`.text`約0xA7000バイト、`.data`は仮想サイズ約4.1MB、`.reloc`あり| **再コンパイル対象** |
| `GAMEDATA\BIN\MSS32.DLL`、`*.M3D` | Miles Sound Systemとその3Dプロバイダ|再コンパイル対象（候補）|
| `GAMEDATA\BIN\IMUSE.DLL` | iMUSE（インタラクティブ音楽）|再コンパイル対象|
| `GAMEDATA\BIN\BINKW32.DLL` | Binkムービーのデコーダ|再コンパイル対象|
| `TPM.EXE` |ランチャー（autorun。MFC系のimportを持つ）|対象外。独自ランチャーで置き換える|
| `Install\*`、`DIRECTX\*` | InstallShield 3系のインストーラ、DirectX 6再頒布物|対象外。インストール時の副作用（レジストリ等）だけ調べて再現する|
| `Install\Fontmake.dll`、`FONTS.BIN`、`GAMEDATA\BIN\FIX3DFNT.EXE`、ルートの0バイトの`SYSFONT.GCF/NDX/SPR` |日本語フォントをインストール時に生成する仕組みと推測（未検証）|要調査（§8）|
| `GAMEDATA\GOBS\BIG.Z`、`VOICE.LAB`、`LOCALIZE.LAB` |主要アーカイブ| ISOから直接読む|
| `GAMEDATA\LEVEL\*.B3D`、`MOVIE\*.BIK/.BIL`、`MUSIC\*.IMC` |レベル、ムービー（と字幕？）、音楽| ISOから直接読む|

`WMAIN.EXE`のimport：`DDRAW`、`DINPUT`、`DSOUND`、`WINMM`、`KERNEL32`、`USER32`、`GDI32`、`ADVAPI32`、`ole32`、`IMM32`、`mss32`、`binkw32`、`iMUSE`。Direct3Dはimportにないため、DirectDrawのCOM（QueryInterface）経由で取得していると推測する。

再コンパイルに有利な点：

- ゲームデータはアーカイブ化されておらず、ISOから直接読める。インストーラを実行する必要がない。
- `.reloc`があるので、データ中のポインタ（コードアドレスを含む）を特定しやすい。関数テーブル・vtableの発見に使える。
- 標準的なセクション構成で、パッカーやコピープロテクトらしき痕跡は見当たらない（セクション名だけで判断しており、未検証）。

## 3.常に守るルール（提案）

- チャットは日本語。コード、コメント、コミットメッセージは英語。
- コードを書き始めたらgitで管理し、作業単位ごとにコミットする。pushは依頼されたときだけ行う。
- Rust workspaceを使用し、依存バージョンはルートの`[workspace.dependencies]`で管理する。
- オリジナルのISO、EXE、参照リポジトリを変更しない。
- インストールの手順を設けない。ISO以外に必要なデータはメモリ上で作り、ディスクにはセーブ・設定・キャッシュだけを、ユーザーが分かる1か所に書く（§4.2）。
- 再コンパイル結果のキャッシュ、ゲーム資産、EXE、メモリダンプ、`.vscode/settings.json`はコミットしない。
- ローカルパスはコミット対象外の`test_games.json`から読む。
- テストは対象コードと同じファイルに置く。実ゲームを使う統合テストのみ別途用意する。
- `crates/`の整数演算はwrapping / checked / saturatingの意味を明示する。ゲスト（x86）の演算の再現にはwrappingを使い、ホスト側のアドレス・長さ計算はcheckedを基本とする。
- **実行時コード生成（JIT）は使わない**。再コンパイルは起動前に完了させ、実行中は生成済みのコードだけを使う（§5.4）。
- unsafeは「実行可能メモリへのロード」「ゲストメモリ領域」「生成コードとのABI境界」「OS APIのFFI」に限定し、それぞれ英語で安全条件を書く。
- ログはfeatureで切り替えられるラッパーマクロ経由。通常の処理は関数で書き、マクロを多用しない。
- 未確認の動作を成功扱いしない。

## 4.段階的な実現（A→B）

最低要件は「現在のWindows 11で起動して遊べること」。そのため、2段階で進める（2026-12-19決定）。

| 段階 |内容|成果物|
|---|---|---|
| A | i686のRustローダーが元の`WMAIN.EXE`と同梱DLLを32bitプロセスに直接読み込み、Win32・DirectXの問題になる部分をRustのHLEで置き換えて実行する|Windows 11（WoW64）で動く32bit版。4K・FPS開放もこの段階でHLEと関数フックにより実装する|
| B |同じHLEを使い、CPU部分を再コンパイルしたx64コードに差し替える|最終形のx64ネイティブ版|

### 4.1段階A：32bitローダー

- `pmre_loader32`（`i686-pc-windows-msvc`）が`WMAIN.EXE`、`MSS32.DLL`、`BINKW32.DLL`、`IMUSE.DLL`を手動でマップし、再配置とimportの解決を行ってからエントリポイントを呼ぶ。
- importの解決先は次の3種類：
  - HLE：DirectDraw/D3D6、DirectSound、DirectInput、レジストリ（仮想化）、パス関連（`GetModuleFileNameA`など）、問題のある`USER32`・`GDI32`の一部（解像度変更、パレット）。
  - 手動マップした同梱DLL：Miles、Bink、iMUSE。
  - 実際のシステムDLL：上記以外（`KERNEL32`のファイルI/O、ヒープなど）。
- まずは全importを実際のシステムDLLに渡したうえで呼出しを記録し、Windows 11で実際に失敗する箇所を特定してから、その部分をHLEに置き換える。
- HLEはゲストメモリへのアクセスを抽象化して書く（段階Aはbase = 0、段階Bは予約領域の先頭）。HLEのコードを段階Bでそのまま使えるようにするため。

### 4.2インストールしない（ISOだけで遊ぶ）

元のインストーラ（16bitのInstallShield 3）は64bit版Windowsでは動かない。そもそも本プロジェクトではインストールという手順を設けない。**ISOがあれば遊べる**ことを要件とし、ユーザーが把握できないデータをディスクに置かない（2026-12-19決定）。

インストーラが行っていた処理（`setup.ins`の文字列から判明）は、起動時にメモリ上で再現する。

| 元の処理 |根拠|本プロジェクトでの扱い|
|---|---|---|
| `GAMEDATA\GOBS\BIG.Z`を`gamedata\gobs\BIG.LAB`に展開する|ゲームは`big.lab`を開く。`BIG.Z`はInstallShield 3の`.Z`アーカイブ（署名`13 5D 65 8C`）で、中身はPKWARE DCLで圧縮された`big.lab`が1件|起動時にメモリ上で展開する（`pmre_ishield`）。121,051,325バイトで、展開には約1.5秒かかる（実測）。ディスクには書かない|
|日本語フォント`SYSFONT.SPR/GCF/NDX`を生成する| `FontMake.DLL`（export：`LECFontMake`）と`INSTALL\fonts.bin`を使う|起動時にメモリ上で生成する。段階Aでは`Fontmake.dll`を手動でマップして呼び出し、後でRustでの再実装を検討する|
|レジストリ`Software\LucasArts Entertainment Company LLC\The Phantom Menace\v1.0`に`Install Path`、`Source Path`、`CD Path`、`Analyze Path`を書く|ゲームは`CD Path`が読めないと「Critical registry entry could not be read」で終了する|仮想レジストリで値を返す。実際のレジストリには書かない|
|ファイルのコピー|インストール先へのコピー内容は未確認|仮想ファイルシステムで、ゲームから見たインストール先とCDの両方をISOとメモリ上の生成物に対応させる|

ディスクに書くのは次のものだけで、保存先は1か所にまとめてランチャーから開けるようにする。

- セーブデータ（ゲームの`.\save\`）と設定（`obi.ini`相当、拡張機能の設定）。
- 段階Bの再コンパイル結果のキャッシュ。何を置いているかをランチャーに表示し、削除できるようにする。キャッシュを作らず毎回メモリ上で再コンパイルする設定も用意する。
- ゲームがログやダンプを書こうとした場合（`debug.log`など）は、既定では書き込みを捨てる。

### 4.3表示と入力（eframeのウィンドウ内に描画）

ディスプレイの解像度や表示モードは一切変更しない（2026-12-19決定）。実際のDirectDrawは読み込まず、ゲームの描画はすべてアプリのウィンドウ内で行う。

- アプリ本体はeframe（egui + wgpu）。メインスレッドがeframeのイベントループを持ち、ゲーム（`WMAIN.EXE`のコード）は別スレッドで動かす。
- DirectDraw/Direct3D 6をRustで実装する（HLE）。サーフェスはメモリ上に持ち、D3Dの描画命令はフレーム単位で記録して、eframeのwgpuコンテキストで再生する（`egui_wgpu`のコールバック）。
- ゲームが作るウィンドウ（クラス`wKernel`）は表示しない。eframeのウィンドウで受けたキーボード・マウス・ゲームパッドの入力を、DirectInputのHLEとゲームのウィンドウメッセージに渡す。
- メニューはeguiのオーバーレイで提供する（設定、キー割り当て、セーブの管理、開発者メニュー）。
- 段階Aでは`pmre_loader32`（i686）がeframeのアプリを兼ねる。wgpuは32bit Windowsでも動くことを最初に確認する。
- 実装が揃うまでは、`DirectDrawCreate`を失敗させてゲームを終了させる（画面を乱さないため）。

参考にする形はYakumo（https://github.com/Thoughts-with-friends/Yakumo 、MIT。PSP版の静的再コンパイル）：

- ISOを指定するだけで遊べる。初回にイメージを検査し、データはユーザーごとのディレクトリにまとめる。
- 自前のウィンドウに描画し、内部解像度やウィンドウの形を自由に変えられる。
- シミュレーションは元の速度のまま、表示だけをフレーム補間で60/120/リフレッシュレートに上げる。ゲームの速度が変わらない。
- アプリ内メニュー、キー割り当て、ゲームパッド、テクスチャパックやMODの管理。

## 5.アーキテクチャ（段階B）

```text
ISO ──► [image] ISO9660 読み取り・版同定（SHA-256 manifest）
          │
          ▼
        [pe] PE ローダ（WMAIN.EXE + 同梱 DLL、import/export/reloc）
          │
          ▼
        [analysis] 逆アセンブル（iced-x86）、関数発見、CFG、ジャンプテーブル、vtable
          │
          ▼
        [ir] x86 → 独自 SSA IR へ変換し、最適化パスを適用
          │
          ▼
        [codegen] Cranelift で x86_64 コードを生成 → キャッシュに保存
          │
          ▼
        [runtime] ゲストメモリ、CPU コンテキスト、ディスパッチ、スレッド、TEB/SEH
          │
          ├─► [hle] Win32（kernel32/user32/gdi32/advapi32/winmm/ole32/imm32）
          ├─► [hle] DirectDraw/Direct3D 6 ─► [render] wgpu
          ├─► [hle] DirectSound ─► WASAPI（cpal）
          └─► [hle] DirectInput ─► Win32 入力 / XInput
```

### 5.1ゲストメモリモデル

- ホストの仮想アドレス空間に4GBの領域を予約し、ゲストの32bitアドレスは`base + addr`で表す。生成コードはbaseを固定レジスタに保持する。
- PEイメージは元のイメージベース（`WMAIN.EXE`は0x400000）に配置する。ゲストのヒープ・スタック・TEBもこの領域内にHLE側で確保する。
- ホストのポインタはゲストに渡さない。COMオブジェクト（DirectDraw等）はゲストメモリ上にvtableを作り、その各エントリをHLE関数へのサンクアドレスにする。
- ゲストのアドレスをRust側で`usize`として扱わない。`GuestAddr(u32)`のような専用型にする。

### 5.2解析

- 関数を発見する起点：エントリポイント、export、relocが指すコードアドレス、直接callの先、vtable、ジャンプテーブル。
- ジャンプテーブルはMSVC 6の典型パターン（`jmp [reg*4+table]`）から境界を求める。
- 解析結果（関数一覧、未解決の間接分岐、推定したデータ領域）はレポートとして出力し、カバレッジを数値で追う。
- 手動の注釈ファイル（`annotations/<sha>.toml`）で関数境界・ジャンプテーブル・呼出規約を補正できるようにする。

### 5.3 IRと最適化（「x86_64 / Win11向け最適化」の中身）

- **フラグ削除**：EFLAGSの生存解析を行い、読まれないフラグは計算しない。命令単位で変換した場合のコストの大半はここで消せる。
- **レジスタ割り当て**：関数内ではゲストのレジスタをSSA値にし、ホストのレジスタに割り当てる。関数境界・間接呼出し・HLE呼出しでのみコンテキスト構造体と同期する。
- **直接呼出し**：再コンパイル済み関数どうしはホストのネイティブcallで結ぶ。importの呼出しはHLE関数を直接呼ぶ。
- **x87 → SSE2**：既定ではf64で計算する。精度制御ワード（Direct3Dが単精度に切り替える等）の再現と80bit精度モードはオプションにする。`_ftol`などのCRT関数は意味を保ったまま高速版に置き換える。
- **ホストCPUの機能に合わせる**：再コンパイルはユーザーのマシンで行うので、CraneliftのISAフラグをホストCPUから検出して使える（AVX2等）。ただしキャッシュのキーにCPUの機能も含める。
- MMXなど拡張命令の有無は、Bink・Milesを解析してから対応範囲を決める。

### 5.4キャッシュと起動

- 保存先は`%LOCALAPPDATA%\phantom_menace_re\cache\<入力SHA-256>\`。キーには入力ハッシュ、再コンパイラのバージョン、CPUの機能、オプションを含める。
- 形式は独自フォーマット（コード片、再配置表、ゲストアドレス → ホスト関数のテーブル）とする。起動時に`VirtualAlloc`で読み込み、`VirtualProtect`で実行可能にする。外部のリンカ・コンパイラはユーザー環境に要求しない。
- 実行中に未知の間接分岐先に到達した場合：
  - 既定：その時点のアドレスと呼出し元を記録して停止する。次回の再コンパイル時に関数発見の起点に加える（プロファイルを使ったAOT補完）。
  - オプション（デバッグ用）：IRインタプリタで継続する。最終形では無効にする。
- 開発者向けに、生成コードの逆アセンブル・IRダンプ・Rust/C風の擬似コード出力をxtaskで提供する。

### 5.5手書き実装への差し替え

- ゲストアドレス（版ごと）から論理的な関数IDへの対応表を持ち、関数ID単位でRust実装を登録すると再コンパイル結果より優先する。
- 用途：バグ回避、Windows 11で問題になる処理の置き換え（タイマー、解像度列挙など）、高解像度化、デバッグ用フック。

### 5.6スレッド・例外

- ゲストのスレッド（Milesのタイマーなど）は、ホストのスレッドとゲストCPUコンテキストを1対1で対応させる。`lock`付き命令はホストのアトミック命令に変換する。
- FSセグメントはTEBをエミュレートしてゲストメモリに置く。SEHチェーンはCRTが使う範囲を再現し、ハードウェア例外（0除算など）はランタイムで捕捉してゲストのSEHに渡す。

### 5.7拡張機能（OpenPhantom相当以上）

OpenPhantom（MIT）のREADMEとwikiに載っている機能を基準にする（2026-12-19に確認）。OpenPhantomはretailのEXEにメモリ上でパッチを当て、dxwrapperでDirectDrawをDirect3D 9に変換している。本プロジェクトでは、同じ改善を「HLE層」と「関数の差し替え（§5.5）」で実現する。

|機能| OpenPhantomの記述|本プロジェクトでの実現方法|
|---|---|---|
|解像度・アスペクト比| 640x480固定の代わりに任意の解像度、ウルトラワイドに対応| D3D6 HLEで内部解像度を仮想化する。ゲームには元の解像度を見せたまま、wgpu側で4K等の解像度で描画する|
| FOV |アスペクト比に合わせて補正し、値も設定できる|射影行列を設定する関数を差し替えるか、HLE側で行列を補正する|
| HUD・メニュー・字幕|表示サイズに合わせて拡縮する| 2D描画（Blt・スクリーン空間のポリゴン）を判別し、基準座標系から拡縮する。字幕サイズも設定できるようにする|
| FPS上限の解除| 30 FPS固定を解除。カメラの減衰、アニメーションのタイミング、シミュレーションのサブステップを補正し、高FPSでも遊び方が変わらない|第一案はYakumoと同じく、シミュレーションを元の刻み（30 FPS）で回し、描画だけを補間する（ゲーム速度が原理的に変わらない）。補間できない部分が残る場合は、該当する関数を差し替えてフレーム時間に依存する計算を補正する。上限：リフレッシュレート連動/無制限/任意の値|
|描画距離・霧|描画距離1.0〜2.5倍、霧の濃さを調整。「描画距離を保つ」設定はメモリ破壊を防ぐガードを外す|元のバッファ上限を解析し、上限を広げたうえで安全に描画距離を伸ばす（ガードは外さない）|
|ウィンドウ|枠あり・サイズ変更可・ボーダーレス| platform層で実装する。Alt+Enterで切り替える|
|入力|マウスルック、横歩き、フリールック、XInputコントローラ| DirectInput HLEでXInputとRaw Inputを統合し、必要な箇所は関数を差し替える|
|ムービー|現代のデコーダで再生し、ウィンドウに合わせて拡縮する（ピラーボックスか全画面）|再コンパイルしたBinkの出力をwgpuで拡縮する|
|不具合の修正|セーブ・ロード時のクラッシュ、床抜け、Intel GPUでのフェード不具合、焦点を失ったときの音楽、会話中のアニメーション| OpenPhantomの該当パッチ（MIT）を読み、日本語版の該当関数に対応させてから差し替える。アドレスは流用しない|
|開発者メニュー| F6：チート、フリーカメラ、エンティティ配置、レベル選択| eguiのオーバーレイで提供する|
|協力プレイ（最大4人）| LAN・インターネット|初期スコープ外。将来の候補|

上記に加えて、wgpuで実現しやすいMSAA、異方性フィルタリング、テクスチャのアップスケール（オプション）を検討する。

方針：

- 改善ごとに設定項目を設ける。設定はキャッシュのキーに含めない（実行時に切り替えられるようにする）。
- 「オリジナル」設定との比較テストを用意する。FPS上限の解除はゲーム速度が変わらないことを入力リプレイで検証する。
- OpenPhantomのコードを参考にする場合は、commit SHAとライセンス表示を記録する。

## 6. Workspace構成案

```text
phantom_menace_re/
  Cargo.toml
  crates/
    pmre_image/      # ISO9660 reader, version identification, manifest
    pmre_pe/         # PE32 loader: sections, imports, exports, relocations
    pmre_ishield/    # InstallShield 3 .Z archive reader + PKWARE DCL (BIG.Z -> BIG.LAB in memory)
    pmre_vfs/        # Virtual file system and registry: the game sees an install backed by the ISO
    pmre_loader32/   # Stage A: i686 loader that maps WMAIN.EXE and routes imports to HLE
    pmre_analysis/   # Disassembly, function discovery, CFG, jump tables
    pmre_ir/         # SSA IR, x86 lifter, optimization passes, reference interpreter
    pmre_codegen/    # Cranelift backend, cache format
    pmre_runtime/    # Guest memory, CPU context, dispatch, threads, TEB/SEH
    pmre_hle/        # Win32 and DirectX HLE (ddraw/d3d6, dsound, dinput, ...)
    pmre_render/     # D3D6 fixed-function semantics on wgpu
    pmre_app/        # Launcher (egui): ISO selection, recompile progress, run
  xtask/             # Analysis reports, dumps, fixtures, packaging
  annotations/       # Per-version manual hints (function bounds, jump tables)
  docs/
    reverse_engineering/
    formats/
    compatibility/
  test_games.example.json
  .gitignore
```

crate名の接頭辞`pmre_`は仮。最初はimage / pe / analysis / xtaskから始め、必要になった時点で分割する。runtimeとhleはGUIに依存させない。

## 7.フェーズ

| Phase |段階|作業|完了条件|
|---|---|---|---|
| 0 | - |同定| ISO読み取り、manifest、PEダンプをxtaskで出力できる（完了）|
| A1 | A | ISOだけで動かす準備| `BIG.LAB`のメモリ上の展開（完了）、`SYSFONT.*`の生成、仮想ファイルシステムと仮想レジストリ|
| A2 | A |ローダー| `WMAIN.EXE`と同梱DLLを手動でマップし、全API呼出しを記録しながらWinMainまで到達する|
| A3 | A |起動| Windows 11で失敗する箇所をHLEで置き換え、タイトル画面と最初のステージまで動かす|
| A4 | A |映像・音・入力のHLE | DirectDraw/D3D6→wgpu、DirectSound→WASAPI、DirectInput→XInput/Raw Input。全編をクリアできる|
| A5 | A |拡張機能| 4K・ウルトラワイド、FOV補正、HUD拡縮、FPS上限の解除（ゲーム速度が変わらないことを確認）、ウィンドウモード|
| B1 | B |解析| `WMAIN.EXE`と同梱DLLの関数発見レポート。未解決の間接分岐の一覧とカバレッジ|
| B2 | B | lifter | x86 → IR変換。命令単位の差分テストに合格する|
| B3 | B | codegen + runtime |再コンパイルしたコードと段階AのHLEで起動し、段階Aと同じ入力リプレイの結果が一致する|
| B4 | B |リリース|元の32bitコードを実行せずに全編を遊べる。性能測定、回帰テスト、配布物の検証|

解像度の仮想化はA4のHLE設計に最初から組み込み、後から追加しない。

## 8.日本語版固有の要件

- フォント生成の仕組み（`Fontmake.dll`、`FONTS.BIN`、`FIX3DFNT.EXE`、`SYSFONT.*`）を調べる。インストール時にWindowsのフォントから生成する仕組みなら、選択肢は次の2つ：
  - `Fontmake.dll`も再コンパイルし、GDIのHLEで実行する。
  - 生成処理をRustで再実装する。
  いずれの場合も、Windows 11のフォント（MSゴシック等）で結果が変わるかを確認する。
- `IMM32`の用途（名前入力など）を調べ、最小限のHLEを用意する。
- 文字コードはShift_JIS / CP932と推測するが、決め打ちしない。生のバイト列を保持し、表示の境界でUnicodeへ変換する。
- インストーラが書き込むレジストリ値（`setup.ins`を解析して求める）を仮想レジストリとして再現する。実際のレジストリは汚さない。
- 日本語ファイルパス、空白を含むパス、読み取り専用メディアを扱えるようにする。
- セーブはランタイムが管理するディレクトリに保存する。既存のセーブを上書きしない。

## 9.テスト

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace`。
- **lifterの差分テスト**：命令列ごとに、i686でネイティブ実行した結果（別プロセスのハーネス、またはUnicorn）とIRインタプリタ・生成コードの実行結果を比べる。レジスタ、フラグ、メモリが一致することを確認する。
- 公開CIでは自作の最小PE fixtureを使う。実ゲームを使うテストはローカル限定。
- オリジナルとの比較：OpenPhantomのパッチを当てたオリジナルをx64dbgで動かし、API呼出しの列やファイルアクセス順をトレースして比べる。
- ゲーム進行は入力リプレイと状態比較、描画は許容誤差つき画像比較、音声はイベント順序で検証する。

## 10.参考資料

|資料| URL |用途|
|---|---|---|
| Yakumo | https://github.com/Thoughts-with-friends/Yakumo |目標とする製品の形（ISOだけで遊ぶ、自前ウィンドウ、フレーム補間、アプリ内メニュー）。MIT |
| OpenPhantom | https://github.com/OpenPhantom/OpenPhantom |同じゲームの互換パッチ、既知の問題と関数。日本語版のアドレスとは一致しない前提で使う|
| PCGamingWiki | https://www.pcgamingwiki.com/wiki/The_Phantom_Menace |既知の問題、技術情報|
| N64Recomp | https://github.com/N64Recomp/N64Recomp |静的再コンパイルの設計（関数単位、ランタイムとの分離）|
| XenonRecomp | https://github.com/hedge-dev/XenonRecomp |静的再コンパイル、ジャンプテーブル解析、ゲストメモリモデル|
| FEX-Emu | https://github.com/FEX-Emu/FEX | x86の意味論（x87、フラグ、SSE）とその最適化|
| box64 | https://github.com/ptitSeb/box64 | x86 → ホスト変換、Win32/Wine連携|
| Wine | https://gitlab.winehq.org/wine/wine | Win32 / DirectDraw / D3D6の意味論|
| Cranelift | https://github.com/bytecodealliance/wasmtime/tree/main/cranelift |コード生成バックエンド|
| iced-x86 | https://github.com/icedland/iced | x86の逆アセンブル|
| Unicorn | https://github.com/unicorn-engine/unicorn | lifterの差分テスト用の参照実行|
| Ghidra / x64dbg | https://github.com/NationalSecurityAgency/ghidra / https://github.com/x64dbg/x64dbg |静的解析・動的解析|
| wgpu / egui / cpal | https://github.com/gfx-rs/wgpu / https://github.com/emilk/egui / https://github.com/RustAudio/cpal |描画、ランチャー、音声出力|

各プロジェクトのバージョン・ライセンス・採用可否は未検証。参照コードを取り込む場合はcommit SHAとライセンスを記録する。

## 11.配布・ライセンス

- 配布するのは再コンパイラ、ランタイム、設定例、ドキュメントだけ。原作のEXE・DLL・音声・画像・ステージ・フォント、およびそれらの再コンパイル結果は含めない。
- 同梱DLL（Miles、Bink、iMUSE）も原作ISOから読み込んで手元で変換するだけで、再頒布はしない。
- プロジェクト自体のライセンスは未決定（MIT / Apache-2.0等が候補）。
- 解析・配布の法的条件は地域や利用条件によって異なるため、公開前に確認する。

## 12.未決事項

- 描画バックエンド：wgpu（第一候補）か、D3D11/12を直接使うか。
- 未知の間接分岐の扱い：停止して記録する（既定案）か、インタプリタで継続するか。
- Milesを再コンパイルするか、MilesのAPI層でHLEするか（まずは再コンパイル+ DirectSoundのHLEを試す）。
- フォント生成の扱い（§8）。
- 正確なビルドの同定（英語版との差分）、`TPM.EXE`と`WMAIN.EXE`の役割分担の確認。

## 13.最初にやること

- [x] gitリポジトリとworkspaceの骨組み（`Cargo.toml`、`.gitignore`、`test_games.example.json`）を作る。
- [x] `pmre_image`：ISO9660リーダとmanifestの出力（xtask）。
- [x] `pmre_pe`：PE32のパース（セクション、import、export、reloc）と、`WMAIN.EXE`と同梱DLLのダンプ。
- [x] `pmre_ishield`：InstallShield 3の`.Z`アーカイブとPKWARE DCLの展開で、`BIG.LAB`をメモリ上に作る。
- [ ] `pmre_loader32`：`WMAIN.EXE`の手動マップ、再配置、import解決、API呼出しの記録。
- [ ] `pmre_vfs`：仮想ファイルシステムと仮想レジストリ（インストール先・CDのパスをISOに対応させる）。
- [ ] `Fontmake.dll`の呼出し方（`LECFontMake`の引数）を調べる。
- [ ] Windows 11で失敗する箇所を記録から特定する。
