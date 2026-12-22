# Client and host source inventory

This is the source index for the [client capability review](client-forks.md) on 13 December 2026. Each link selects the exact revision examined. There are **291 public repository names, 283 distinct commits**. Aliases with the same commit are retained so that a project rename is visible. The set includes clients, hosts, common libraries, project documentation, companion components and upstream references.

The starting points were the named pairs, searches for extended GameStream clients and hosts, and the first page of up to 100 public direct forks by stars for each of ClassicOldSong/Apollo, ClassicOldSong/moonlight-android, LizardByte/Sunshine, Nonary/Vibepollo, RamazanKara/nightjar and moonlight-stream/{moonlight-qt, moonlight-android, moonlight-common-c}. All entries with at least five stars on those pages were included. Following links between these projects identified additional hosts, clients and transports. AlkaidLab/moonlight-qt could not be pinned and is excluded. This is a bounded snapshot. Private forks, other branches, inaccessible projects and newly created or lightly starred forks can add requirements.

We also enumerated direct public forks of Nightjar (32), Rubylight (30), Eclipse (0), Umbra (1), Polaris (24) and Nova (9). All 96 returned a default branch head. Of these, 61 were already in the history checked for their parent. The 35 other heads gave 33 distinct commits. We included their source snapshots in the table and compared paired URL, SDP and control literals against each parent. The comparison found no additional paired URL or private control ID after case normalization. It would miss computed names, changed payloads, semantic changes and other transports. The larger default-branch survey uses a narrower file set and is reported separately.

The [follow-up review](client-fork-gaps.md) compares source files for those 33 revisions and inspects the handlers behind the route declarations. It adds routes missed by the earlier literal comparison, including registrations through helpers and a second router. The original snapshot and default-head totals below remain separate from the follow-up.

The [14 December follow-up](client-fork-gaps.md#changes-justified-by-callers) checks selected source files at 686 client revisions and links further sender and receiver pairs at their own pins. It reuses the inventory below. Keep the counts separate.

## Public default branches

Across 16 parents, the public lists yielded **6,973 distinct fork names**. Of these, 5,297 default heads were in the corresponding parent's history. Another **1,490 heads at 1,333 distinct commits** were outside that history. We did not resolve 186 heads. A head in history does not mean every branch is in history. A head outside history can reflect a rebase, a rename or a merge with no new wire behavior.

We combined public fork list pages, deduplicated names, queried the Git HEAD of each accessible repository and compared the resulting commit with the full ancestry of the pinned parent revision. None of the 16 history stores remained shallow. These are point-in-time reads across multiple requests. GitHub listing order, deleted forks and changing default branches can affect the results. Eclipse returned an empty list. This is a survey of direct public forks, with selected descendants in the broader source index. It cannot establish the absence of additional implementations.

| Parent at comparison | Forks | In history | Other | Unavailable | Other with selected files or snapshot |
| --- | ---: | ---: | ---: | ---: | ---: |
| [RamazanKara/nightjar](https://github.com/RamazanKara/nightjar/tree/f657c7e8c251bcbdea20ae65342a379521f1bf9b) | 32 | 23 | 9 | 0 | 9 |
| [RamazanKara/Rubylight](https://github.com/RamazanKara/Rubylight/tree/421c45fd58991acc694c8dd606467801571a58b3) | 30 | 27 | 3 | 0 | 3 |
| [PreceptorOfMagic/Eclipse](https://github.com/PreceptorOfMagic/Eclipse/tree/2bbfda83298b385a841d5aa7f97ca5e681a4b990) | 0 | 0 | 0 | 0 | 0 |
| [PreceptorOfMagic/Umbra](https://github.com/PreceptorOfMagic/Umbra/tree/61d455043d0646501faf2d1ac2526ff67cb0e073) | 1 | 1 | 0 | 0 | 0 |
| [papi-ux/polaris](https://github.com/papi-ux/polaris/tree/7fc6a3024774d3742d559072283952a527539cd8) | 24 | 3 | 21 | 0 | 21 |
| [papi-ux/nova](https://github.com/papi-ux/nova/tree/4d6c40f573989a6abc7088a94af9696df05094be) | 9 | 7 | 2 | 0 | 2 |
| [ClassicOldSong/Apollo](https://github.com/ClassicOldSong/Apollo/tree/adc5c5a0bd80831ce495434bb16aee2cd4175fb8) | 459 | 358 | 91 | 10 | 91 |
| [Nonary/Vibepollo](https://github.com/Nonary/Vibepollo/tree/227cd5ef792e80fdbaf23a281bd705a392ad67be) | 174 | 132 | 41 | 1 | 41 |
| [AlkaidLab/foundation-sunshine](https://github.com/AlkaidLab/foundation-sunshine/tree/50040579ae531aa91c774260ccde404a40e1c91d) | 281 | 238 | 38 | 5 | 38 |
| [Open-Pantheon/Hermes](https://github.com/Open-Pantheon/Hermes/tree/e82e5e8d300307f5f8047c1926fd4d4420ef7746) | 34 | 24 | 9 | 1 | 9 |
| [Koloses/Solarflare](https://github.com/Koloses/Solarflare/tree/48ae555e73428926ae4be234f15513967a839397) | 3 | 2 | 1 | 0 | 1 |
| [LizardByte/Sunshine](https://github.com/LizardByte/Sunshine/tree/070831821d7a96145ccaf2a9874c783e900b085b) | 2584 | 1954 | 507 | 123 | 507 |
| [ClassicOldSong/moonlight-android](https://github.com/ClassicOldSong/moonlight-android/tree/c5cf27f4dc822db0e863c4691e7a70c74bea977a) | 442 | 319 | 119 | 4 | 119 |
| [moonlight-stream/moonlight-common-c](https://github.com/moonlight-stream/moonlight-common-c/tree/268247a0165e806bfd842b4adb2442b269213e04) | 375 | 275 | 97 | 3 | 97 |
| [moonlight-stream/moonlight-qt](https://github.com/moonlight-stream/moonlight-qt/tree/c8b3e89113a08457ca3ec0d17a8dbc822f3d581e) | 1496 | 1192 | 279 | 25 | 279 |
| [moonlight-stream/moonlight-android](https://github.com/moonlight-stream/moonlight-android/tree/b33c5453ca91370e2802d8596dc24543fadcc672) | 1029 | 742 | 273 | 14 | 273 |
| **Total** | **6,973** | **5,297** | **1,490** | **186** | **1,490** |

The named six used broader source snapshots for the other heads. For the remaining parents we checked pinned host `src/nvhttp.cpp`, `src/rtsp.cpp` and `src/stream.cpp`, Common C `src/ControlStream.c` and `src/SdpGenerator.c`, Qt `app/backend/nvhttp.cpp` and `app/streaming/session.cpp`, or Android `app/src/main/java/com/limelight/nvstream/http/NvHTTP.java`. 3,136 of 3,205 file checks yielded a file. We compared literal routes, candidate URLs, extension attributes and selected families of message numbers against the initial reference set. 206 of the 1,490 heads also appear in the broader index below. At least one selected or indexed code file was present for 1,489 of those heads. A snapshot without matching code adds no implementation evidence. File counts measure coverage, not reviewed or working features.

## Broader source index

The following counts are **triage signals only**. They measure source files, including test code, with a case-insensitive text match. Numbers shared between protocols, commented out handlers, fixtures and unrelated constants can match. A zero may mean that the wire implementation is in a submodule or an excluded file. 5 repositories have no scanned code in this set. The review of sender and receiver paths is recorded separately.

* **Files** counts regular files up to 2,000,000 bytes with a source extension in C, C++, Objective-C, Rust, Java, Kotlin, Swift, C#, Go, Python, JS, TS, Vue, QML, Svelte, Dart, GDScript, Zig or protobuf. The scan skipped nested build, dist, locale, locales, node_modules, third_party, translations and vendor trees. Submodules were not followed automatically.
* **HTTP** counts files mentioning serverinfo, applist, appasset or a selected clipboard, native, Polaris or Hestia URL prefix.
* **SDP** counts files containing an x-nv-, x-ss- or x-rl- attribute.
* **IDs** counts files with a hexadecimal literal in 0x3000–0x3003 or 0x5500–0x56ff.
* **Media** counts files mentioning RTSP, WebRTC, rtpmap, mic-uplink, adaptiveFec, DualSense or haptics as a word.

| Repository at revision | Commit | Files | HTTP | SDP | IDs | Media |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| [1harios/moonlight-qt](https://github.com/1harios/moonlight-qt/tree/a0a8b70bc17509405a0bd0d25581c5f26a0a5228) | `a0a8b70bc1` | 169 | 10 | 0 | 0 | 1 |
| [1harios/Sunshine](https://github.com/1harios/Sunshine/tree/f0a00ae35683dfd5742952fb4cf99edf268b57fd) | `f0a00ae356` | 164 | 1 | 1 | 3 | 10 |
| [4had45/moonlit-artemis](https://github.com/4had45/moonlit-artemis/tree/9b23b8c3295f0681d5e16db78572df10837bee21) | `9b23b8c329` | 291 | 9 | 0 | 1 | 4 |
| [8run0/Sunshine](https://github.com/8run0/Sunshine/tree/3329052f942d66291ade0e12a2cb2f071ffff571) | `3329052f94` | 136 | 1 | 1 | 2 | 6 |
| [AbSomeone/Sunshine](https://github.com/AbSomeone/Sunshine/tree/b97b742e25c9b6dc2bc51ace409e7b45486f1ae4) | `b97b742e25` | 198 | 1 | 1 | 3 | 13 |
| [Abyss-c0re/moonlight-android](https://github.com/Abyss-c0re/moonlight-android/tree/f0c44d8a55861eab673c7afc891f19e60542d512) | `f0c44d8a55` | 243 | 9 | 0 | 1 | 4 |
| [acmiyaguchi/moonlight-common-c](https://github.com/acmiyaguchi/moonlight-common-c/tree/10aebb70b05978794daea0884fbb7535cd15b247) | `10aebb70b0` | 33 | 1 | 1 | 0 | 5 |
| [AeonNoeA/moonlight-android](https://github.com/AeonNoeA/moonlight-android/tree/61d6c445f4300ab8fa0425b06a0621c687ef4798) | `61d6c445f4` | 77 | 2 | 0 | 0 | 0 |
| [Ainierheokami/moonlight-common-c](https://github.com/Ainierheokami/moonlight-common-c/tree/b495866f73fa85b2e46cc6e525e97718d3cefb40) | `b495866f73` | 44 | 5 | 3 | 3 | 11 |
| [alandao/moonlight-android](https://github.com/alandao/moonlight-android/tree/b2a36c2c7384e85029412753b1575f58d6be913c) | `b2a36c2c73` | 80 | 2 | 0 | 0 | 0 |
| [alantian/moonlight-common-c](https://github.com/alantian/moonlight-common-c/tree/2fb11e1929a3822e54abaa8990de4b5e049fc051) | `2fb11e1929` | 57 | 9 | 9 | 6 | 13 |
| [Alex-Baldwin/yuancheng-client](https://github.com/Alex-Baldwin/yuancheng-client/tree/2db86e96b4b36c326c12ccd2ab06a736b0ba1252) | `2db86e96b4` | 260 | 15 | 3 | 6 | 10 |
| [AlexWorland/apollo](https://github.com/AlexWorland/apollo/tree/c57b1a274f670773f815c035f901da342ceebb8a) | `c57b1a274f` | 228 | 1 | 1 | 3 | 15 |
| [AlkaidLab/foundation-sunshine](https://github.com/AlkaidLab/foundation-sunshine/tree/50040579ae531aa91c774260ccde404a40e1c91d) | `50040579ae` | 1767 | 20 | 11 | 21 | 190 |
| [AlkaidLab/moonlight-audio-haptics](https://github.com/AlkaidLab/moonlight-audio-haptics/tree/c4f1b8c4b978129a96fdacd5249b2c5ddf7bd467) | `c4f1b8c4b9` | 93 | 0 | 0 | 0 | 81 |
| [AlkaidLab/moonlight-harmony](https://github.com/AlkaidLab/moonlight-harmony/tree/8b7a5e469562a7ab50a12db5f57799b6e26a6b02) | `8b7a5e4695` | 96 | 2 | 0 | 2 | 7 |
| [alonsojr1980/moonlight-android-turbo](https://github.com/alonsojr1980/moonlight-android-turbo/tree/62bff92e38003ad06f532a7cf4d93ec358a8490f) | `62bff92e38` | 264 | 9 | 0 | 1 | 4 |
| [alucardlockon/moonlight-android](https://github.com/alucardlockon/moonlight-android/tree/f173b434d7f3eca73ffc7a626cdea8dbeb1cc104) | `f173b434d7` | 75 | 2 | 0 | 0 | 0 |
| [alwinvollmer/Sunshine](https://github.com/alwinvollmer/Sunshine/tree/d370f7cffc7492c5c991b8958ce4d918fb466e17) | `d370f7cffc` | 210 | 1 | 1 | 1 | 14 |
| [andygrundman/moonlight-qt](https://github.com/andygrundman/moonlight-qt/tree/fe5a0aea981381c15f98f30856fc370837fbdfe5) | `fe5a0aea98` | 184 | 10 | 0 | 0 | 1 |
| [anyosag/Apollo](https://github.com/anyosag/Apollo/tree/0a4c810755b8d5dcdd13b62df3d5edd7c8eb397a) | `0a4c810755` | 360 | 11 | 5 | 4 | 26 |
| [Argon2000/moonlight-web-stream-tsla](https://github.com/Argon2000/moonlight-web-stream-tsla/tree/88a1e0d2a963e07aa53f8e2229567c60234f158d) | `88a1e0d2a9` | 98 | 4 | 0 | 0 | 22 |
| [athlan20/moonlight-android-L3R3](https://github.com/athlan20/moonlight-android-L3R3/tree/eb17b8c3708d1ca788b481399f1ba680682cf626) | `eb17b8c370` | 235 | 9 | 0 | 1 | 4 |
| [Attect/moonlight-android-Attect](https://github.com/Attect/moonlight-android-Attect/tree/d52140f4517ff07bd85d073ab5907ce0c6d0d2d3) | `d52140f451` | 239 | 9 | 0 | 1 | 4 |
| [Axixi2233/moonlight-android](https://github.com/Axixi2233/moonlight-android/tree/f0f0ac9ba1cf01600750bb276523b3ed2ecccb0a) | `f0f0ac9ba1` | 465 | 14 | 0 | 1 | 21 |
| [Axixi2233/moonlight-qt](https://github.com/Axixi2233/moonlight-qt/tree/18c9f089fdb020dadea6694ca6b7d242deb4320d) | `18c9f089fd` | 175 | 10 | 0 | 0 | 1 |
| [Axixi2233/Sunshine](https://github.com/Axixi2233/Sunshine/tree/6a7b78d448982b6939ffbea877c50b118043ec29) | `6a7b78d448` | 295 | 4 | 1 | 1 | 25 |
| [AyberkA0/moonlight-macos-framegen](https://github.com/AyberkA0/moonlight-macos-framegen/tree/309b18be3b793e6badceb8007df3b18387b2fff3) | `309b18be3b` | 184 | 10 | 0 | 0 | 2 |
| [Backbone-Labs/Fuji-Sunshine](https://github.com/Backbone-Labs/Fuji-Sunshine/tree/1aa9ed2fc9240eaba0652d98f3010f2469cfb936) | `1aa9ed2fc9` | 236 | 1 | 1 | 3 | 13 |
| [bcrtvkcs/moonlight-zenith-android](https://github.com/bcrtvkcs/moonlight-zenith-android/tree/d1a44b3caaa89321f9ef56439c7f5d948bc8e0af) | `d1a44b3caa` | 295 | 10 | 0 | 2 | 5 |
| [benjweaver/Vibepollo](https://github.com/benjweaver/Vibepollo/tree/37a4a19355658fafe3b8061541dc768a4dfefe31) | `37a4a19355` | 1855 | 9 | 3 | 10 | 167 |
| [Biggemott/moonlight-android](https://github.com/Biggemott/moonlight-android/tree/ffeed5c0708a27cd188eae3f6f0556cd6ce9f5d9) | `ffeed5c070` | 76 | 2 | 0 | 0 | 0 |
| [bjmbjm207/moonlight-android-customResOnClient-systemShortcutForHost](https://github.com/bjmbjm207/moonlight-android-customResOnClient-systemShortcutForHost/tree/32a4845126a2943315184e80d5de50c828be1866) | `32a4845126` | 238 | 9 | 0 | 1 | 4 |
| [BlackBearRevived/ProsperoLight](https://github.com/BlackBearRevived/ProsperoLight/tree/a102f76a996ebc1b3e79fe9ed855a08bf947e622) | `a102f76a99` | 297 | 4 | 0 | 1 | 17 |
| [bpseditor/Sunshine](https://github.com/bpseditor/Sunshine/tree/9e1b83cd40f9042c4c779f38fdc33528734ec54f) | `9e1b83cd40` | 289 | 1 | 2 | 2 | 18 |
| [BryanHaley/moonlight-android](https://github.com/BryanHaley/moonlight-android/tree/4317e26f9f4bd413f54db363a97c78fb36895bb6) | `4317e26f9f` | 73 | 2 | 0 | 0 | 0 |
| [bushshrub/Sunshine](https://github.com/bushshrub/Sunshine/tree/eed5328e0896b713cd6296f7443fe35212c40715) | `eed5328e08` | 137 | 1 | 1 | 2 | 6 |
| [CattoSalad/polaris](https://github.com/CattoSalad/polaris/tree/575a2f6d03b17a399ecd686b1123c04ae7abadf6) | `575a2f6d03` | 307 | 1 | 1 | 3 | 18 |
| [cbec-dev/polaris](https://github.com/cbec-dev/polaris/tree/4dc71e4e0d972fcc99b5f13c049a49f175de74f1) | `4dc71e4e0d` | 366 | 3 | 1 | 3 | 21 |
| [chezjv/Sunshine](https://github.com/chezjv/Sunshine/tree/f8bb4b04acfa361dc2452cb9cd3b9dd05563c2ef) | `f8bb4b04ac` | 0 | 0 | 0 | 0 | 0 |
| [chkuendig/Sunshine](https://github.com/chkuendig/Sunshine/tree/aaf118ab237443b39a1b8fea287efd7f7729cc6d) | `aaf118ab23` | 137 | 1 | 1 | 2 | 6 |
| [chrisohearn/polaris](https://github.com/chrisohearn/polaris/tree/1ba8f717e41f032a47c0b9d634d4557ca273a561) | `1ba8f717e4` | 1449 | 20 | 2 | 6 | 97 |
| [ChromaticAberration/moonlight-android](https://github.com/ChromaticAberration/moonlight-android/tree/825fea58af1467e74b5983554ef5d01522c881a2) | `825fea58af` | 73 | 3 | 0 | 0 | 0 |
| [ClassicOldSong/Apollo](https://github.com/ClassicOldSong/Apollo/tree/adc5c5a0bd80831ce495434bb16aee2cd4175fb8) | `adc5c5a0bd` | 209 | 1 | 1 | 3 | 14 |
| [ClassicOldSong/moonlight-android](https://github.com/ClassicOldSong/moonlight-android/tree/c5cf27f4dc822db0e863c4691e7a70c74bea977a) | `c5cf27f4dc` | 295 | 9 | 0 | 1 | 4 |
| [ClassicOldSong/moonlight-common-c](https://github.com/ClassicOldSong/moonlight-common-c/tree/c999436858471dfefa7617af3b7dc03ec1644ce4) | `c999436858` | 36 | 5 | 3 | 2 | 9 |
| [colin-foster-in-advantage/moonlight-android](https://github.com/colin-foster-in-advantage/moonlight-android/tree/db4b7b8f9dc0c3e11d0bd8e94a323f9d7ca978e1) | `db4b7b8f9d` | 76 | 2 | 0 | 0 | 0 |
| [coreydeli/polaris](https://github.com/coreydeli/polaris/tree/de8d152de13a7351f8e903a3a3d7dd11ac374b9e) | `de8d152de1` | 1296 | 20 | 1 | 5 | 76 |
| [craigmdennis/Vibepollo](https://github.com/craigmdennis/Vibepollo/tree/198b206dbe57ca83ced441b61762448f531ed78b) | `198b206dbe` | 1781 | 8 | 3 | 9 | 161 |
| [cybern0id/moonlight-common-c](https://github.com/cybern0id/moonlight-common-c/tree/96c912f366d323cb2167733c65f27175defe55a4) | `96c912f366` | 30 | 1 | 1 | 0 | 5 |
| [damob-byun/moonlight-common-c](https://github.com/damob-byun/moonlight-common-c/tree/4e8d2a3ec1fd392b9adfb81de16a7472b410ef99) | `4e8d2a3ec1` | 37 | 5 | 3 | 4 | 9 |
| [damob-byun/Sunshine](https://github.com/damob-byun/Sunshine/tree/9d3769e7095e45f8f66cdbbfbf34e2fab7d34806) | `9d3769e709` | 201 | 1 | 1 | 3 | 12 |
| [DanielD2G/ClueHost](https://github.com/DanielD2G/ClueHost/tree/c1b7d1a054846f8771c074248baa5652a85f507c) | `c1b7d1a054` | 1559 | 9 | 3 | 7 | 151 |
| [DanielD2G/ClueLight](https://github.com/DanielD2G/ClueLight/tree/20b9173616c120e6aeec048334fd417a3a76888e) | `20b9173616` | 5221 | 341 | 117 | 368 | 707 |
| [DanieleS/scirocco](https://github.com/DanieleS/scirocco/tree/8988e49b4b2b1da9bb7160dffd39bd8f8de860e5) | `8988e49b4b` | 1888 | 15 | 16 | 23 | 168 |
| [DanielGongN/Sunshine](https://github.com/DanielGongN/Sunshine/tree/6ac613b40432521935d33effe5f8966f91ad1624) | `6ac613b404` | 268 | 4 | 1 | 1 | 17 |
| [danielnma/Sunshine](https://github.com/danielnma/Sunshine/tree/4d8fe9d4e8c4c2220ba3faf0292104e1a505973e) | `4d8fe9d4e8` | 137 | 1 | 1 | 2 | 6 |
| [Darkatek7/ProsperoSunshine](https://github.com/Darkatek7/ProsperoSunshine/tree/1e0802bd6891980431981c05f8efa97322fa36be) | `1e0802bd68` | 369 | 12 | 3 | 2 | 52 |
| [dcatcher9/Apollo-3D](https://github.com/dcatcher9/Apollo-3D/tree/a6b5336a77b9e18c998ef211de306d8a2ca79da0) | `a6b5336a77` | 1145 | 2 | 3 | 10 | 51 |
| [dcatcher9/moonlight-android](https://github.com/dcatcher9/moonlight-android/tree/dc086417452ba7376c421737189ee58fcfe2b2be) | `dc08641745` | 659 | 19 | 1 | 2 | 9 |
| [deeptesh-rout/Sunshine](https://github.com/deeptesh-rout/Sunshine/tree/aadd6eec19f5fc1027e530a017b672409b31de1e) | `aadd6eec19` | 182 | 1 | 1 | 3 | 12 |
| [DELOS-STREAM/DELOS-android](https://github.com/DELOS-STREAM/DELOS-android/tree/53c69ea32fdbf0965a5980615a84a1a2ee50f452) | `53c69ea32f` | 1809 | 26 | 0 | 9 | 80 |
| [DELOS-STREAM/DELOS-apple](https://github.com/DELOS-STREAM/DELOS-apple/tree/963380b7d78adc4d1be0a8bd670a139650d66eec) | `963380b7d7` | 792 | 27 | 0 | 5 | 86 |
| [DELOS-STREAM/DELOS-linux](https://github.com/DELOS-STREAM/DELOS-linux/tree/73effe6b19f543abcc48828a26274cba37ac8f4c) | `73effe6b19` | 2091 | 33 | 0 | 16 | 105 |
| [derflacco/moonlight-android](https://github.com/derflacco/moonlight-android/tree/8157555264bf1b77eb76261755805cdbba26c3c2) | `8157555264` | 294 | 9 | 0 | 1 | 4 |
| [devostafa/Dawnlight-Android](https://github.com/devostafa/Dawnlight-Android/tree/f74ca3775633eb272181f5656b01cce00bd7d76e) | `f74ca37756` | 291 | 9 | 0 | 1 | 4 |
| [diablodiab/moonlight-android](https://github.com/diablodiab/moonlight-android/tree/7d1b7df8e1bd7157be68a317d688cd6fae97dcc6) | `7d1b7df8e1` | 77 | 2 | 0 | 0 | 0 |
| [doTg4msuNg/Apollo](https://github.com/doTg4msuNg/Apollo/tree/0d28f02aca81e138159470e886d913be1fb6240b) | `0d28f02aca` | 209 | 1 | 1 | 3 | 14 |
| [DragonSpirit/moonlight-android](https://github.com/DragonSpirit/moonlight-android/tree/ae317628903c90695fc0bcbc6553cb467bcc39fc) | `ae31762890` | 67 | 2 | 0 | 0 | 0 |
| [DuoStream/Duo](https://github.com/DuoStream/Duo/tree/6bfea1d965bb0482739565a8cd36f4bd8a0c20e6) | `6bfea1d965` | 0 | 0 | 0 | 0 | 0 |
| [DylanDeWolff/limelight-android](https://github.com/DylanDeWolff/limelight-android/tree/950558cb1523f7a0023a53b5d5355fdeb0c60dc6) | `950558cb15` | 392 | 3 | 0 | 0 | 5 |
| [Eckobrew/moonlight-android](https://github.com/Eckobrew/moonlight-android/tree/9eee6aa22afb74b7f20dd411c619d464c58c4b69) | `9eee6aa22a` | 1057 | 10 | 3 | 10 | 18 |
| [Eclipse-Stream/Eclipse](https://github.com/Eclipse-Stream/Eclipse/tree/487df8e87880ffc04ca2c68f009385efdcdb65a0) | `487df8e878` | 157 | 0 | 0 | 0 | 0 |
| [Elkiehirvi/polaris](https://github.com/Elkiehirvi/polaris/tree/2d40b55cfd524aed53938bc67d5e3b2315b329b1) | `2d40b55cfd` | 1300 | 20 | 1 | 5 | 76 |
| [FarisR99/Vibepollo](https://github.com/FarisR99/Vibepollo/tree/a4b2a05fc541d0e772faeaf77c4ab146d5bff208) | `a4b2a05fc5` | 1870 | 9 | 3 | 10 | 169 |
| [FelixSmtt/polaris](https://github.com/FelixSmtt/polaris/tree/cd15ec59e0af217c91d2bedc2422a8f1ef6f02af) | `cd15ec59e0` | 434 | 6 | 1 | 3 | 27 |
| [Florke64/moonlightvr](https://github.com/Florke64/moonlightvr/tree/65e6618c690e72d908aa0b49451fe55a6ba3bb73) | `65e6618c69` | 245 | 9 | 0 | 1 | 4 |
| [FoggyBytes/StreamLight](https://github.com/FoggyBytes/StreamLight/tree/07051c7c7fe0bbd4f814548d2482c8c77f47a1cb) | `07051c7c7f` | 2294 | 23 | 5 | 27 | 35 |
| [FoggyBytes/StreamTweak](https://github.com/FoggyBytes/StreamTweak/tree/98ac9a0904fd78901d638e612c980b170b097a25) | `98ac9a0904` | 119 | 3 | 0 | 0 | 5 |
| [foxtrotdragon/moonlight-android-Android-x86](https://github.com/foxtrotdragon/moonlight-android-Android-x86/tree/47f57174c0890041ffcf5263b0c34094fe3b1853) | `47f57174c0` | 76 | 2 | 0 | 0 | 0 |
| [gabavares/gabs-remote-host](https://github.com/gabavares/gabs-remote-host/tree/b52dec37ffb1e58bc311f476b87719d3791963c0) | `b52dec37ff` | 337 | 5 | 2 | 1 | 19 |
| [games-on-whales/wolf](https://github.com/games-on-whales/wolf/tree/10f286b394fe94cfa5442652ac5c39df44260482) | `10f286b394` | 126 | 6 | 4 | 1 | 14 |
| [GaryOderNichts/moonlight-common-c](https://github.com/GaryOderNichts/moonlight-common-c/tree/c8d177ee189040f3c603b113887bddf98c68e0da) | `c8d177ee18` | 33 | 3 | 1 | 0 | 8 |
| [Gilleece/moonlight-android-xr](https://github.com/Gilleece/moonlight-android-xr/tree/75d92f2559a91c92a68f05f14fc472b7284cc034) | `75d92f2559` | 439 | 11 | 0 | 3 | 5 |
| [gnattu/moonlight-qt](https://github.com/gnattu/moonlight-qt/tree/15e337fff804e10f43bbf3ca31db0bcf13a32065) | `15e337fff8` | 174 | 10 | 0 | 0 | 1 |
| [GoldenBread/Rubylight](https://github.com/GoldenBread/Rubylight/tree/bff0ad6248dbfea4d9f3d0bdedad97f9b372b929) | `bff0ad6248` | 5211 | 326 | 93 | 303 | 630 |
| [GregoryIvo/polaris](https://github.com/GregoryIvo/polaris/tree/8c895b9fc6c3208554f98ae633442a456cfc2324) | `8c895b9fc6` | 305 | 1 | 1 | 3 | 18 |
| [GuiDev1994/aurora-tv](https://github.com/GuiDev1994/aurora-tv/tree/71aa742e2595d8b8e83ebb60dfb3ec0a37a5db6d) | `71aa742e25` | 271 | 17 | 1 | 1 | 9 |
| [happyharryh/moonlight-qt](https://github.com/happyharryh/moonlight-qt/tree/2e63f28d2d39ddde052625d5efea6afcdfd9405b) | `2e63f28d2d` | 188 | 10 | 0 | 0 | 1 |
| [harleybong/nightjar_webos_4.4](https://github.com/harleybong/nightjar_webos_4.4/tree/b0769d5c89bc04278d7dc502b0c3cfe6d691321c) | `b0769d5c89` | 1229 | 132 | 52 | 140 | 126 |
| [harleynascimento130-eng/nightjar](https://github.com/harleynascimento130-eng/nightjar/tree/76c80a990d52555fcb47a09a4cf5050fea961024) | `76c80a990d` | 3000 | 240 | 60 | 204 | 204 |
| [harveywuk/polaris](https://github.com/harveywuk/polaris/tree/e9f9005e95c08b1ba6150744edd2856fd3ec53f5) | `e9f9005e95` | 488 | 6 | 1 | 3 | 28 |
| [helindustries/Sunshine](https://github.com/helindustries/Sunshine/tree/5ddb953c49cf543b9dbea344ed389a42794faf11) | `5ddb953c49` | 304 | 2 | 2 | 2 | 18 |
| [herranova/Lina](https://github.com/herranova/Lina/tree/93d025aca8d5840871d4c465088db25a939befc1) | `93d025aca8` | 13 | 1 | 0 | 0 | 1 |
| [HexJacaranda/Sunshine](https://github.com/HexJacaranda/Sunshine/tree/09dff341056a26c1a41121a068327a3f8d9616df) | `09dff34105` | 93 | 1 | 1 | 2 | 6 |
| [hgaiser/moonshine](https://github.com/hgaiser/moonshine/tree/f803a216eb7625bc10f6a72c656b826be37d0a85) | `f803a216eb` | 108 | 4 | 2 | 1 | 24 |
| [iankendrick/polaris](https://github.com/iankendrick/polaris/tree/52bc0c7a81b6313099a7a57d439e0a3808bd0090) | `52bc0c7a81` | 283 | 1 | 1 | 3 | 14 |
| [ImVexi/sunbeam](https://github.com/ImVexi/sunbeam/tree/f60ca26c966005891e03e353021fcd0ab99ec77e) | `f60ca26c96` | 215 | 0 | 0 | 0 | 3 |
| [invider42/polaris](https://github.com/invider42/polaris/tree/316925b542097d46ff2b27ea80edc7f6acb9d816) | `316925b542` | 330 | 1 | 1 | 3 | 18 |
| [itsme228/moonlight-common-c](https://github.com/itsme228/moonlight-common-c/tree/085ff78737d2cecca2803a3031ce9dedf70f7b33) | `085ff78737` | 35 | 5 | 4 | 4 | 10 |
| [JacKAsterisK/Sunshine](https://github.com/JacKAsterisK/Sunshine/tree/d3391ae480a21e0eb766c5c81d398cbfc2038812) | `d3391ae480` | 259 | 1 | 1 | 1 | 17 |
| [JackPeterFletch/limelight](https://github.com/JackPeterFletch/limelight/tree/3253e4bc6a3047fe3cd6b81536562983d38f728a) | `3253e4bc6a` | 68 | 1 | 0 | 0 | 0 |
| [jacksonpate/zenith](https://github.com/jacksonpate/zenith/tree/d79eed08ba5362e8674e4800c6a2a67e421bf953) | `d79eed08ba` | 253 | 1 | 1 | 2 | 16 |
| [JamesLewisLiu/moonlight-android](https://github.com/JamesLewisLiu/moonlight-android/tree/12a249999350722260f5eef613de57653e117f53) | `12a2499993` | 80 | 2 | 0 | 0 | 0 |
| [jasonjrm/Sunshine](https://github.com/jasonjrm/Sunshine/tree/1af2a7da193421922d134d9a93a9af0d5aa1c31d) | `1af2a7da19` | 326 | 2 | 2 | 2 | 23 |
| [jiangcuo/Sunshine-ntlm](https://github.com/jiangcuo/Sunshine-ntlm/tree/ca17e44602e63f024db996241f4a2442a0ee823d) | `ca17e44602` | 208 | 1 | 1 | 1 | 14 |
| [JimothySnicket/Apollo](https://github.com/JimothySnicket/Apollo/tree/dd99a82247de72ad16b8804ae85822ddc8222c3a) | `dd99a82247` | 209 | 1 | 1 | 3 | 14 |
| [JimothySnicket/moonlight-mic](https://github.com/JimothySnicket/moonlight-mic/tree/d6832b56754bdd6323aac0f34bac683192118ff4) | `d6832b5675` | 0 | 0 | 0 | 0 | 0 |
| [jlobue10/moonlight-android](https://github.com/jlobue10/moonlight-android/tree/06419ae07b8ed423bf7e19e9ab6cd27d56ce3982) | `06419ae07b` | 675 | 16 | 2 | 3 | 10 |
| [jlobue10/moonlight-common-c](https://github.com/jlobue10/moonlight-common-c/tree/aeba988e0a302145eff2e70fa3e11cd98ec01f5d) | `aeba988e0a` | 34 | 5 | 3 | 2 | 9 |
| [jlobue10/moonlight-qt-arm](https://github.com/jlobue10/moonlight-qt-arm/tree/76ee502543a2305afe06205644611975e3636737) | `76ee502543` | 716 | 14 | 1 | 0 | 17 |
| [JoeCorrell/sunshine-ds](https://github.com/JoeCorrell/sunshine-ds/tree/cf52f4b6f33cc9d143f0f6bb67c9891fe3563e54) | `cf52f4b6f3` | 219 | 1 | 1 | 1 | 15 |
| [joeyenfield/moonlight-android](https://github.com/joeyenfield/moonlight-android/tree/f1b6a90c6ee7e3644a8ea6e9fa14ccb918946e6d) | `f1b6a90c6e` | 80 | 2 | 0 | 0 | 0 |
| [Julian-Florez/moonlight-android](https://github.com/Julian-Florez/moonlight-android/tree/ab07001c388b07f2f2086a89378436d13d8ab091) | `ab07001c38` | 236 | 9 | 0 | 1 | 4 |
| [jvanderv42/nightjar](https://github.com/jvanderv42/nightjar/tree/afde4c6ce1541b299c4c9fea740910ee154d8298) | `afde4c6ce1` | 2076 | 157 | 55 | 119 | 156 |
| [KaiC5504/Sunshine](https://github.com/KaiC5504/Sunshine/tree/df8d8ce63516be391150ed20186a8bc644a9e30e) | `df8d8ce635` | 318 | 1 | 2 | 1 | 19 |
| [kgiann/gamelink-host](https://github.com/kgiann/gamelink-host/tree/c3b8fdd0e7a71603f82b0cc3236560e4daec26db) | `c3b8fdd0e7` | 381 | 3 | 2 | 1 | 40 |
| [KindaScared/nightjar](https://github.com/KindaScared/nightjar/tree/f2a23957fa109715143eceb88472b9a8c93a7b0d) | `f2a23957fa` | 2973 | 237 | 60 | 202 | 200 |
| [kmobs/moonlight-qt](https://github.com/kmobs/moonlight-qt/tree/d872e25a1a2a7c50e79ae84ad331196dd55f25e5) | `d872e25a1a` | 653 | 13 | 1 | 0 | 8 |
| [kmreisi/limelight-android](https://github.com/kmreisi/limelight-android/tree/a18aa2698513ae5b7b585e68ffc49fb1f23ad955) | `a18aa26985` | 236 | 8 | 0 | 1 | 4 |
| [Kokorone/nightjar](https://github.com/Kokorone/nightjar/tree/723475397851449cccb934a459dcf34827a72432) | `7234753978` | 3009 | 238 | 60 | 200 | 202 |
| [Koloses/aurora-android](https://github.com/Koloses/aurora-android/tree/4c8d1aff08e85c758543a42cf8f07572f062d5d3) | `4c8d1aff08` | 313 | 9 | 0 | 1 | 4 |
| [Koloses/aurora-qt](https://github.com/Koloses/aurora-qt/tree/2c574a9e79da5b3fa95bab90ffd3d322f5d63ac0) | `2c574a9e79` | 198 | 10 | 0 | 0 | 1 |
| [Koloses/Solarflare](https://github.com/Koloses/Solarflare/tree/48ae555e73428926ae4be234f15513967a839397) | `48ae555e73` | 229 | 1 | 2 | 1 | 15 |
| [KotLikeCat/moonlight-common-c](https://github.com/KotLikeCat/moonlight-common-c/tree/43479b63acde4b48cab7e5efeaec83ff056b6a21) | `43479b63ac` | 34 | 5 | 3 | 2 | 9 |
| [KotLikeCat/Vibepollo](https://github.com/KotLikeCat/Vibepollo/tree/bfd4fe94751ce884434bff2db021e95fbd701072) | `bfd4fe9475` | 1272 | 4 | 3 | 4 | 103 |
| [kozakemi/nightjar](https://github.com/kozakemi/nightjar/tree/c5238ebf914bb6ce8f3796ca32a72eab1a659bb3) | `c5238ebf91` | 3035 | 240 | 60 | 204 | 207 |
| [kunolabs/Nimbus](https://github.com/kunolabs/Nimbus/tree/8325b8f43ba7ec6f49579cc78ce72fe4f49b7f12) | `8325b8f43b` | 421 | 1 | 1 | 3 | 49 |
| [leopck/Sunshine](https://github.com/leopck/Sunshine/tree/2e2e9b76d8c0d3b0ef7bcf2ab940ccf9ae36b5cb) | `2e2e9b76d8` | 325 | 1 | 2 | 1 | 20 |
| [lhw/polaris](https://github.com/lhw/polaris/tree/e6c3941b76c581a050b0028e80c8806f14d33af1) | `e6c3941b76` | 533 | 6 | 1 | 3 | 30 |
| [linckosz/moonlight-qt](https://github.com/linckosz/moonlight-qt/tree/4b80e6df5c33b2ace43be6294482cb85a963e883) | `4b80e6df5c` | 251 | 10 | 0 | 2 | 1 |
| [linckosz/moonlight-web](https://github.com/linckosz/moonlight-web/tree/624ecb083c98343bc89fd5233de9ffbf1ee128f0) | `624ecb083c` | 2245 | 42 | 0 | 5 | 141 |
| [LizardByte/Sunshine](https://github.com/LizardByte/Sunshine/tree/070831821d7a96145ccaf2a9874c783e900b085b) | `070831821d` | 323 | 2 | 2 | 1 | 21 |
| [logabell/apollo-microphone](https://github.com/logabell/apollo-microphone/tree/997940627f8942f8091610280ceffead55bbf0ce) | `997940627f` | 213 | 1 | 1 | 3 | 14 |
| [logabell/moonlight-android](https://github.com/logabell/moonlight-android/tree/3397ec7750969466ad8983364ee1a33182bbffa1) | `3397ec7750` | 295 | 9 | 0 | 1 | 4 |
| [logabell/moonlight-qt-mic](https://github.com/logabell/moonlight-qt-mic/tree/78bb1f04cf958fe286a6f0aae82e904d1f15a9ee) | `78bb1f04cf` | 179 | 10 | 0 | 0 | 1 |
| [loki-47-6F-64/sunshine](https://github.com/loki-47-6F-64/sunshine/tree/e4c9c292e57d39136df2d46d1e9b66eba53f3bd3) | `e4c9c292e5` | 121 | 1 | 1 | 2 | 6 |
| [LordDeimos/moonlight-common-c](https://github.com/LordDeimos/moonlight-common-c/tree/daaf3289028566cbb03d1c0d25724f174eb5234e) | `daaf328902` | 36 | 5 | 3 | 2 | 9 |
| [LordDeimos/Sunshine](https://github.com/LordDeimos/Sunshine/tree/b6dd5ecb9962e4872a2770a2ce61d80ebe0b2fa5) | `b6dd5ecb99` | 198 | 1 | 1 | 3 | 13 |
| [lordra9-svg/Apollo](https://github.com/lordra9-svg/Apollo/tree/ac0b422e0f90f729edfdb7b71f90017e54a997e3) | `ac0b422e0f` | 222 | 3 | 4 | 3 | 14 |
| [luxus/polaris](https://github.com/luxus/polaris/tree/fa124fa1da858487d5a8af0c01f76da346c2b11c) | `fa124fa1da` | 476 | 6 | 1 | 3 | 28 |
| [lyc8503/moonlight-android-no-keyboard-shortcut](https://github.com/lyc8503/moonlight-android-no-keyboard-shortcut/tree/51212df15172807e240947f43ddeeb70b8846233) | `51212df151` | 236 | 8 | 0 | 1 | 4 |
| [M-Hamza007/xFlow-moonlight-qt](https://github.com/M-Hamza007/xFlow-moonlight-qt/tree/0a3d48e628ab59cf37ca50af1b2699f73647ec98) | `0a3d48e628` | 166 | 10 | 0 | 0 | 1 |
| [m33ts4k0z/moonlight-qt-rk](https://github.com/m33ts4k0z/moonlight-qt-rk/tree/9710fa197a2fc554b02a95415cb2464dbcf20c27) | `9710fa197a` | 177 | 10 | 0 | 0 | 1 |
| [makafild/Sunshine](https://github.com/makafild/Sunshine/tree/56d0b7ba2adeef1a9bf6c784139829d746e68080) | `56d0b7ba2a` | 421 | 1 | 1 | 3 | 14 |
| [MardariG/moonlight-android](https://github.com/MardariG/moonlight-android/tree/591ee63ae27b9780c6752cb4b8dd7c54a0e815a4) | `591ee63ae2` | 79 | 2 | 0 | 0 | 0 |
| [mariotaku/moonlight-tv](https://github.com/mariotaku/moonlight-tv/tree/80052697e46047c0c2b5f1627d8858e580c27054) | `80052697e4` | 222 | 16 | 0 | 0 | 1 |
| [Marssvoodoo/Apollo](https://github.com/Marssvoodoo/Apollo/tree/2454b5f83d1cc959b77beda201633324828c3858) | `2454b5f83d` | 213 | 1 | 1 | 3 | 14 |
| [mattxslv/annex](https://github.com/mattxslv/annex/tree/c6c2f7605d89b885ced1650f6ad57c68ed1a02af) | `c6c2f7605d` | 33 | 0 | 0 | 0 | 0 |
| [MaurilhoB/moonlight-android](https://github.com/MaurilhoB/moonlight-android/tree/43518f3d13c651c467b659771dac2410c36e19cc) | `43518f3d13` | 237 | 8 | 0 | 1 | 4 |
| [maxayalacz/nightjar](https://github.com/maxayalacz/nightjar/tree/46cbfb7a61775f7f9a07fb3281ff929661ee9a55) | `46cbfb7a61` | 2119 | 172 | 43 | 116 | 149 |
| [mhadifilms/Screener](https://github.com/mhadifilms/Screener/tree/223d5fe5b4ba597f62627853dc1fde586f7ccb3d) | `223d5fe5b4` | 433 | 16 | 4 | 4 | 25 |
| [MiraiSubject/moonlight-android](https://github.com/MiraiSubject/moonlight-android/tree/456359c23cf83b2c7e0e8e752ca8187d73dab54e) | `456359c23c` | 76 | 2 | 0 | 0 | 0 |
| [MobinYengejehi/Artemis](https://github.com/MobinYengejehi/Artemis/tree/42eb11abf8954aa11b24900e2d5ae670f94d43b6) | `42eb11abf8` | 264 | 9 | 0 | 1 | 4 |
| [monstrobishi/moonlight-android](https://github.com/monstrobishi/moonlight-android/tree/ed319d27b84184f49f36efc1f49fc2d0dad1a4de) | `ed319d27b8` | 80 | 2 | 0 | 0 | 0 |
| [MoonCastDev/moonlight-android](https://github.com/MoonCastDev/moonlight-android/tree/5e41a3a1e3bdd2a970a507aeb7601c34e4fc4e26) | `5e41a3a1e3` | 353 | 14 | 1 | 2 | 16 |
| [moonlight-stream/moonlight-android](https://github.com/moonlight-stream/moonlight-android/tree/b33c5453ca91370e2802d8596dc24543fadcc672) | `b33c5453ca` | 119 | 8 | 0 | 2 | 4 |
| [moonlight-stream/moonlight-chrome](https://github.com/moonlight-stream/moonlight-chrome/tree/1371ccc76679c5e6cbc74677690c4b1e26e9ec94) | `1371ccc766` | 118 | 4 | 0 | 0 | 2 |
| [moonlight-stream/moonlight-common-c](https://github.com/moonlight-stream/moonlight-common-c/tree/268247a0165e806bfd842b4adb2442b269213e04) | `268247a016` | 37 | 6 | 4 | 2 | 9 |
| [moonlight-stream/moonlight-embedded](https://github.com/moonlight-stream/moonlight-embedded/tree/98676614ee2dc9ea0e83a05e278c229590f35fa9) | `98676614ee` | 71 | 3 | 0 | 0 | 1 |
| [moonlight-stream/moonlight-ios](https://github.com/moonlight-stream/moonlight-ios/tree/002c6a0dae293f61edc671cbdb79075ed853cb10) | `002c6a0dae` | 97 | 9 | 0 | 0 | 3 |
| [moonlight-stream/moonlight-qt](https://github.com/moonlight-stream/moonlight-qt/tree/c8b3e89113a08457ca3ec0d17a8dbc822f3d581e) | `c8b3e89113` | 185 | 10 | 0 | 0 | 1 |
| [Moonlight-the-Fried-Fish/moonlight-ios-NativeMultiTouchPassthrough](https://github.com/Moonlight-the-Fried-Fish/moonlight-ios-NativeMultiTouchPassthrough/tree/53974ff0b52c878973745699972d2f93a073a76d) | `53974ff0b5` | 756 | 13 | 0 | 4 | 5 |
| [MoreOrLessSoftware/moonlight-android](https://github.com/MoreOrLessSoftware/moonlight-android/tree/3099557670469fab7c3637dc3a234081800f5087) | `3099557670` | 338 | 9 | 0 | 2 | 5 |
| [MoreOrLessSoftware/moonlight-common-c](https://github.com/MoreOrLessSoftware/moonlight-common-c/tree/4be141740d8540df58e9ebf0cb2f02289ea8d8dc) | `4be141740d` | 34 | 5 | 4 | 3 | 10 |
| [MoreOrLessSoftware/moonlight-qt](https://github.com/MoreOrLessSoftware/moonlight-qt/tree/83066677be5107f5eb7afee47f7b8f2579428279) | `83066677be` | 250 | 10 | 0 | 1 | 2 |
| [MoreOrLessSoftware/Sunshine](https://github.com/MoreOrLessSoftware/Sunshine/tree/23bf2d827a74c11237c0b938b2e355814d8f2f81) | `23bf2d827a` | 292 | 3 | 2 | 2 | 32 |
| [mrb113/moonlight-common-c](https://github.com/mrb113/moonlight-common-c/tree/00a03ebef56c8f815afc87f814e9032beb515e4e) | `00a03ebef5` | 31 | 3 | 1 | 0 | 5 |
| [MrCreativ3001/moonlight-web-stream](https://github.com/MrCreativ3001/moonlight-web-stream/tree/19ea1e6c183812b418c0eb714a753652a1a57f02) | `19ea1e6c18` | 141 | 0 | 0 | 0 | 22 |
| [MrOz59/Hestia](https://github.com/MrOz59/Hestia/tree/9d50e3b9ff66acef24e7f793cc34023ca1610d4f) | `9d50e3b9ff` | 195 | 10 | 0 | 0 | 1 |
| [mspeedo/moonlight-qt](https://github.com/mspeedo/moonlight-qt/tree/3c3ed6592d492f6f364940b13cd6904d406eba19) | `3c3ed6592d` | 185 | 10 | 0 | 0 | 1 |
| [Msv777/moonlight-android-QuestHorizontal](https://github.com/Msv777/moonlight-android-QuestHorizontal/tree/dbadd7f5ee5a248817f0fa8743c83e2a37c3eac7) | `dbadd7f5ee` | 235 | 8 | 0 | 1 | 4 |
| [MTTARora/Phase---Android](https://github.com/MTTARora/Phase---Android/tree/e11949c94eca40d05b2bf101d3a0e6f7203f3734) | `e11949c94e` | 333 | 10 | 0 | 0 | 1 |
| [MuhamadRifkii/moonlight-android](https://github.com/MuhamadRifkii/moonlight-android/tree/4f294ea86750112cf7b9530428669d4faa1caecf) | `4f294ea867` | 251 | 8 | 0 | 1 | 4 |
| [nanaoniiiii/sunshine](https://github.com/nanaoniiiii/sunshine/tree/ad0c7f16cc1c564f946b1dffa69f032093fb02a0) | `ad0c7f16cc` | 228 | 0 | 0 | 1 | 8 |
| [NanashiGIT/nightjar](https://github.com/NanashiGIT/nightjar/tree/c5a137f41beeb6c1d20f205ad8d5bb41b7fe23a3) | `c5a137f41b` | 2941 | 235 | 58 | 177 | 201 |
| [natinusala/moonlight-common-c](https://github.com/natinusala/moonlight-common-c/tree/d436ea45b76d3504904f955f15d427ad84f04312) | `d436ea45b7` | 31 | 3 | 1 | 0 | 5 |
| [navyas321/vibemis](https://github.com/navyas321/vibemis/tree/04beac9efeeafc89e9d66039840dec7936124c86) | `04beac9efe` | 270 | 12 | 0 | 0 | 3 |
| [Neguete10/twilight](https://github.com/Neguete10/twilight/tree/1c840dafc99339f9fe42191077c681f963a36156) | `1c840dafc9` | 333 | 14 | 1 | 9 | 8 |
| [nikolas-sturm/Sunshine](https://github.com/nikolas-sturm/Sunshine/tree/c83cd2df7ae42fc0db6d0ccf622deea89962f3d1) | `c83cd2df7a` | 218 | 1 | 1 | 1 | 16 |
| [Nonary/moonlight-common-c](https://github.com/Nonary/moonlight-common-c/tree/3904f225290bdadee0bed640d268a9125b17c0b4) | `3904f22529` | 55 | 7 | 4 | 10 | 13 |
| [Nonary/moonlight-qt](https://github.com/Nonary/moonlight-qt/tree/61cff94a0af7d3f2db7cb8819cba5f15e8619156) | `61cff94a0a` | 785 | 14 | 1 | 0 | 19 |
| [Nonary/Vibepollo](https://github.com/Nonary/Vibepollo/tree/227cd5ef792e80fdbaf23a281bd705a392ad67be) | `227cd5ef79` | 1772 | 7 | 3 | 9 | 161 |
| [Nonary/vibeshine](https://github.com/Nonary/vibeshine/tree/9a05afeb90d1b4b6dfde15d996fbdb84aa870180) | `9a05afeb90` | 1719 | 7 | 3 | 9 | 150 |
| [NortheBridge/luminalshine](https://github.com/NortheBridge/luminalshine/tree/8be224f9c95c4ead8bdb3021486b34ed44466306) | `8be224f9c9` | 611 | 8 | 1 | 5 | 72 |
| [nyteghost/vibebeam](https://github.com/nyteghost/vibebeam/tree/3e31063bcc0c69453e06e7745051043e5499d246) | `3e31063bcc` | 1838 | 7 | 4 | 11 | 166 |
| [nyteghost/vibelight](https://github.com/nyteghost/vibelight/tree/7e4a224a9c89d3243e3b316bd0443f3bc85ced92) | `7e4a224a9c` | 852 | 14 | 1 | 1 | 18 |
| [olokkm-zz/moonlight-common-c](https://github.com/olokkm-zz/moonlight-common-c/tree/d837a6c01c6d35ac011a275eb33aa2b0b90723d3) | `d837a6c01c` | 33 | 1 | 1 | 0 | 5 |
| [OnePlay-Internet/moonlight-common-c](https://github.com/OnePlay-Internet/moonlight-common-c/tree/fb918cd556cd49a22f4acf78a58372201e5f0128) | `fb918cd556` | 38 | 5 | 3 | 3 | 10 |
| [Open-Pantheon/Hermes](https://github.com/Open-Pantheon/Hermes/tree/e82e5e8d300307f5f8047c1926fd4d4420ef7746) | `e82e5e8d30` | 368 | 6 | 2 | 7 | 22 |
| [Open-Pantheon/Hermes-KMS](https://github.com/Open-Pantheon/Hermes-KMS/tree/d7e661663dd7a2ade59e0b0a96b54eb1b21247c8) | `d7e661663d` | 23 | 0 | 0 | 0 | 0 |
| [Open-Pantheon/hermescope](https://github.com/Open-Pantheon/hermescope/tree/8c4666e7564172ba52a4426ba304cd8cc1ee4e62) | `8c4666e756` | 149 | 0 | 0 | 1 | 0 |
| [Open-Pantheon/hestia](https://github.com/Open-Pantheon/hestia/tree/b52eb8f99db2d8ff5945c78c4c373f4842fa18e2) | `b52eb8f99d` | 264 | 12 | 8 | 3 | 16 |
| [OrsonYT/Orcraft-Host](https://github.com/OrsonYT/Orcraft-Host/tree/dd39c17f5b119149dfb357a2c6c8633acfec9655) | `dd39c17f5b` | 323 | 2 | 2 | 1 | 21 |
| [pabragin/moonlight-common-c](https://github.com/pabragin/moonlight-common-c/tree/874ac9548f1bd6f095ef2b435c42cdde460e7821) | `874ac9548f` | 34 | 5 | 3 | 2 | 9 |
| [pabragin/moonlight-tcl](https://github.com/pabragin/moonlight-tcl/tree/0db6d4f2898452e0b35279ddfa5f5ba020e7ff56) | `0db6d4f289` | 273 | 9 | 0 | 2 | 10 |
| [pandaxult/VibepolloGamesir](https://github.com/pandaxult/VibepolloGamesir/tree/c32276dd38d89cd5867311f04e08d049183baca4) | `c32276dd38` | 1826 | 9 | 3 | 10 | 166 |
| [papi-ux/nova](https://github.com/papi-ux/nova/tree/4d6c40f573989a6abc7088a94af9696df05094be) | `4d6c40f573` | 1752 | 47 | 1 | 3 | 47 |
| [papi-ux/polaris](https://github.com/papi-ux/polaris/tree/7fc6a3024774d3742d559072283952a527539cd8) | `7fc6a30247` | 1449 | 20 | 2 | 6 | 97 |
| [penkamaster/moonlight-android](https://github.com/penkamaster/moonlight-android/tree/5f3c849d43d7209b817ca459a341ff2537ee7392) | `5f3c849d43` | 82 | 2 | 0 | 0 | 0 |
| [peyo-hd/moonlight](https://github.com/peyo-hd/moonlight/tree/af5bd501f712cc4f47b12b50b6b7ce38eac83e31) | `af5bd501f7` | 399 | 2 | 0 | 0 | 5 |
| [Phonedolly/moonlight-android](https://github.com/Phonedolly/moonlight-android/tree/c88686f2fb8b5c48d1cdd0f69bd85147572e04c5) | `c88686f2fb` | 80 | 2 | 0 | 0 | 0 |
| [Pixelstrudel/polaris](https://github.com/Pixelstrudel/polaris/tree/ba166ef862cf7ab07549b9067a935b939fe0a9e8) | `ba166ef862` | 398 | 5 | 1 | 3 | 26 |
| [poipoi300/Sunshine](https://github.com/poipoi300/Sunshine/tree/09c38c5a2608aaedbac806249cbcfc35aecf7271) | `09c38c5a26` | 320 | 3 | 7 | 1 | 22 |
| [PreceptorOfMagic/Eclipse](https://github.com/PreceptorOfMagic/Eclipse/tree/2bbfda83298b385a841d5aa7f97ca5e681a4b990) | `2bbfda8329` | 575 | 32 | 2 | 0 | 4 |
| [PreceptorOfMagic/Eclipse-Umbra-Project-Hub](https://github.com/PreceptorOfMagic/Eclipse-Umbra-Project-Hub/tree/de4f886f7fafe413d59b3704fc8b8a0d05f8d2d0) | `de4f886f7f` | 0 | 0 | 0 | 0 | 0 |
| [PreceptorOfMagic/Umbra](https://github.com/PreceptorOfMagic/Umbra/tree/61d455043d0646501faf2d1ac2526ff67cb0e073) | `61d455043d` | 236 | 5 | 2 | 3 | 18 |
| [qiin2333/foundation-sunshine](https://github.com/qiin2333/foundation-sunshine/tree/50040579ae531aa91c774260ccde404a40e1c91d) | `50040579ae` | 1767 | 20 | 11 | 21 | 190 |
| [qiin2333/moonlight-android](https://github.com/qiin2333/moonlight-android/tree/01639b1a78df813ff6cd2cfb382431b366a80826) | `01639b1a78` | 1234 | 21 | 2 | 12 | 136 |
| [qiin2333/moonlight-qt](https://github.com/qiin2333/moonlight-qt/tree/d271ac014b7787b2760c69455d58656e9036b244) | `d271ac014b` | 470 | 13 | 0 | 1 | 50 |
| [qiin2333/moonlight-vplus](https://github.com/qiin2333/moonlight-vplus/tree/01639b1a78df813ff6cd2cfb382431b366a80826) | `01639b1a78` | 1234 | 21 | 2 | 12 | 136 |
| [qiin2333/Sunshine](https://github.com/qiin2333/Sunshine/tree/50040579ae531aa91c774260ccde404a40e1c91d) | `50040579ae` | 1767 | 20 | 11 | 21 | 190 |
| [QuantuMobileSoftware/moonlight-common-c](https://github.com/QuantuMobileSoftware/moonlight-common-c/tree/9f1897149c963d5aed620343d34e822993587810) | `9f1897149c` | 31 | 3 | 1 | 0 | 5 |
| [qxj006/foundation-sunshine](https://github.com/qxj006/foundation-sunshine/tree/55b5c00c3580af4f4bfccda465dd60cb94fb9219) | `55b5c00c35` | 296 | 3 | 1 | 4 | 16 |
| [rafay-pk/moonlight-qt](https://github.com/rafay-pk/moonlight-qt/tree/7b135b60cb462f797545704a411770b86d015bc3) | `7b135b60cb` | 166 | 10 | 0 | 0 | 1 |
| [RamazanKara/nightjar](https://github.com/RamazanKara/nightjar/tree/f657c7e8c251bcbdea20ae65342a379521f1bf9b) | `f657c7e8c2` | 3196 | 251 | 71 | 221 | 277 |
| [RamazanKara/Rubylight](https://github.com/RamazanKara/Rubylight/tree/421c45fd58991acc694c8dd606467801571a58b3) | `421c45fd58` | 5256 | 344 | 117 | 371 | 712 |
| [RamazanKara/Vibepollo](https://github.com/RamazanKara/Vibepollo/tree/4d098106709d415828e1e3204422aef10150872e) | `4d09810670` | 496 | 1 | 1 | 1 | 53 |
| [ramhaidar/Vibepollo](https://github.com/ramhaidar/Vibepollo/tree/d5fcb568b5e7d055839192cd98f8295aec4c98a8) | `d5fcb568b5` | 678 | 4 | 1 | 1 | 66 |
| [RasbariNepal/rasbari-common-c](https://github.com/RasbariNepal/rasbari-common-c/tree/948dd12ea079ef116f27b817d8b759d11bd6fb5a) | `948dd12ea0` | 45 | 5 | 5 | 2 | 9 |
| [revillajavier74-blip/nova](https://github.com/revillajavier74-blip/nova/tree/b40b279888276efc3ea2194e42fe66cb3e24e400) | `b40b279888` | 1544 | 43 | 0 | 3 | 43 |
| [rexq57/moonlight-android](https://github.com/rexq57/moonlight-android/tree/e6114113995339a477272ee214c11a01fd951149) | `e611411399` | 228 | 8 | 0 | 0 | 1 |
| [richardlhsim-oss/NightJar-Enhanced](https://github.com/richardlhsim-oss/NightJar-Enhanced/tree/d6cdbf414a60f708e1167fbe246b0d6d7ae14e98) | `d6cdbf414a` | 2998 | 238 | 59 | 209 | 204 |
| [richplant/polaris](https://github.com/richplant/polaris/tree/d34d72992376ba1247840dfe1469b21fe0f539f7) | `d34d729923` | 383 | 5 | 1 | 3 | 26 |
| [rjwittams/polaris](https://github.com/rjwittams/polaris/tree/fee1e27df58de0978cceca0a22499867c583f4d3) | `fee1e27df5` | 366 | 3 | 1 | 3 | 21 |
| [Roguelogic/Vibepollo](https://github.com/Roguelogic/Vibepollo/tree/f738147a2fd478903878a2b98c0f77f1da0454af) | `f738147a2f` | 690 | 6 | 5 | 5 | 43 |
| [RootBloader/moonlight-common-c](https://github.com/RootBloader/moonlight-common-c/tree/764d83d16adcb775d806814779f1bea67c62c941) | `764d83d16a` | 35 | 5 | 3 | 2 | 8 |
| [rstanislav/moonlight-common-c](https://github.com/rstanislav/moonlight-common-c/tree/54a94c806ea0204c7452fb0ec36a681005ed8657) | `54a94c806e` | 33 | 1 | 1 | 0 | 5 |
| [RyensX/moonlight-next](https://github.com/RyensX/moonlight-next/tree/bd4f8587bfb61d5e024f41ac6dc5cd6be36092fe) | `bd4f8587bf` | 307 | 11 | 0 | 1 | 4 |
| [Ryo448/Sunshine-do-ryo](https://github.com/Ryo448/Sunshine-do-ryo/tree/83dfe1ce1160083f68a8dc08a965506e9c3d4a28) | `83dfe1ce11` | 326 | 2 | 2 | 4 | 21 |
| [s0ckz/limelight-android](https://github.com/s0ckz/limelight-android/tree/085d1e31b7fdb63029c749f81b2614dced80a182) | `085d1e31b7` | 178 | 1 | 0 | 0 | 2 |
| [Salzem/moonlight-android](https://github.com/Salzem/moonlight-android/tree/7dc02c733ef498295c02e6a306699a5eb9688de4) | `7dc02c733e` | 397 | 2 | 0 | 0 | 5 |
| [sblocktechnologies/moonlight-fold](https://github.com/sblocktechnologies/moonlight-fold/tree/c2eb161bbe57d4d31acd679dd6c5ec59e0eb2c74) | `c2eb161bbe` | 270 | 9 | 0 | 2 | 4 |
| [sddd1234567/moonlight-android](https://github.com/sddd1234567/moonlight-android/tree/00a23d0a99bbb232c5083ab3d41fc9b1574d048f) | `00a23d0a99` | 84 | 2 | 0 | 0 | 0 |
| [Se7enbrc/glimmer](https://github.com/Se7enbrc/glimmer/tree/715a8de206db9a308a2eb58759997cd32937161e) | `715a8de206` | 1065 | 79 | 18 | 13 | 103 |
| [shad0w77-code/eclipse](https://github.com/shad0w77-code/eclipse/tree/beca6a2e3ba586e0e9334692ab8a29e249c92854) | `beca6a2e3b` | 305 | 9 | 0 | 1 | 4 |
| [SicarioGaming/moonlight-common-c](https://github.com/SicarioGaming/moonlight-common-c/tree/6917da83e29e95d7168f596c709b5ef2d2e2cbed) | `6917da83e2` | 35 | 6 | 4 | 2 | 9 |
| [SicarioGaming/Starwire](https://github.com/SicarioGaming/Starwire/tree/f2a921d4493392aa31c4a8c49cf0520d07f0cd6d) | `f2a921d449` | 604 | 18 | 0 | 13 | 62 |
| [silverpoetry/moonlight-qt](https://github.com/silverpoetry/moonlight-qt/tree/933e41a9c09033ae61d9b64a0f6c220b08147a5f) | `933e41a9c0` | 200 | 10 | 0 | 0 | 1 |
| [silverpoetry/Sunshine](https://github.com/silverpoetry/Sunshine/tree/a36417e75e8feb2f65dd6220df644a4174cbeb1d) | `a36417e75e` | 274 | 1 | 2 | 1 | 17 |
| [simplysanatori/moonlight-xr-lepton](https://github.com/simplysanatori/moonlight-xr-lepton/tree/fec5aa1c5a292d71a62c989b5aafeacd0ef7b2b6) | `fec5aa1c5a` | 440 | 11 | 0 | 3 | 5 |
| [simplysanatori/moonlight-xr-steam-frame](https://github.com/simplysanatori/moonlight-xr-steam-frame/tree/73eb34b59466a1cccd762d8627e0379b37303d7c) | `73eb34b594` | 567 | 25 | 1 | 4 | 14 |
| [skyhua0224/moonlight-macos-enhanced](https://github.com/skyhua0224/moonlight-macos-enhanced/tree/ea9303ff31b5a2957a42f091920267ec30dac949) | `ea9303ff31` | 468 | 46 | 1 | 7 | 64 |
| [skyiron/polaris](https://github.com/skyiron/polaris/tree/7910cb1f3062285ac6c518b4e90707b7d8dfba0e) | `7910cb1f30` | 1142 | 17 | 1 | 5 | 69 |
| [SOVLOOKUP/hermes-sunshine](https://github.com/SOVLOOKUP/hermes-sunshine/tree/9f4639a6893b59cacdad9b4a706ab593ddff1c2b) | `9f4639a689` | 1 | 0 | 0 | 0 | 0 |
| [Studio-Catharsis-Creative-Lab/simpleminded-sunshine](https://github.com/Studio-Catharsis-Creative-Lab/simpleminded-sunshine/tree/b56180f288f9e2ac87d0b3efcb0928f2c58d7564) | `b56180f288` | 318 | 2 | 2 | 1 | 18 |
| [SunshineStream/Sunshine](https://github.com/SunshineStream/Sunshine/tree/070831821d7a96145ccaf2a9874c783e900b085b) | `070831821d` | 323 | 2 | 2 | 1 | 21 |
| [superuser404notfound/Polyseat](https://github.com/superuser404notfound/Polyseat/tree/0b19539529260094846d7425b2d78b5c42d2c45f) | `0b19539529` | 155 | 4 | 0 | 1 | 6 |
| [Taveszfito/Apollo-Extended](https://github.com/Taveszfito/Apollo-Extended/tree/70ebba60a464e9769d1f800ac0ce669d62a0efdd) | `70ebba60a4` | 251 | 1 | 1 | 3 | 23 |
| [Taveszfito/Artemis-Extended-Native-Wireless-DualSense-Features](https://github.com/Taveszfito/Artemis-Extended-Native-Wireless-DualSense-Features/tree/46431c50600051f6f70960bddd38b65a28c66135) | `46431c5060` | 321 | 9 | 0 | 3 | 33 |
| [Taveszfito/moonlight-android](https://github.com/Taveszfito/moonlight-android/tree/46431c50600051f6f70960bddd38b65a28c66135) | `46431c5060` | 321 | 9 | 0 | 3 | 33 |
| [Taveszfito/moonlight-extended](https://github.com/Taveszfito/moonlight-extended/tree/aee77e490f85e78b6d5bde68f3c3309fdd5063cc) | `aee77e490f` | 188 | 10 | 0 | 1 | 10 |
| [tB0nE/polaris](https://github.com/tB0nE/polaris/tree/73014f91dc64b5510fec84f2f7eaf9f67065dc94) | `73014f91dc` | 448 | 6 | 1 | 3 | 27 |
| [tB0nE/Vibepollo](https://github.com/tB0nE/Vibepollo/tree/59cb1bddf739551476d53f52cd7d6c2f2db873b4) | `59cb1bddf7` | 1796 | 7 | 3 | 9 | 161 |
| [The-Fried-Fish/VoidLink-previously-moonlight-zwm](https://github.com/The-Fried-Fish/VoidLink-previously-moonlight-zwm/tree/53974ff0b52c878973745699972d2f93a073a76d) | `53974ff0b5` | 756 | 13 | 0 | 4 | 5 |
| [TheChoconut/Sunshine](https://github.com/TheChoconut/Sunshine/tree/803aebd34b63d4803b8952635c62fc6158877a61) | `803aebd34b` | 121 | 1 | 1 | 2 | 6 |
| [TheElixZammuto/moonlight-xbox](https://github.com/TheElixZammuto/moonlight-xbox/tree/353ebdde73df2c4067a5d118fdc611ff8dac155d) | `353ebdde73` | 192 | 5 | 0 | 0 | 1 |
| [thejswaggart/ProsperoSunshine](https://github.com/thejswaggart/ProsperoSunshine/tree/6ed79ebcebecf17cbdb5b13083c518366df0fd02) | `6ed79ebceb` | 280 | 9 | 4 | 0 | 25 |
| [TheM3dium/mareshine](https://github.com/TheM3dium/mareshine/tree/c0e0f448f3450e2211d6c1717e8f40dcb4fa4ec7) | `c0e0f448f3` | 381 | 0 | 0 | 1 | 1 |
| [thinkonmay/moonlight-android](https://github.com/thinkonmay/moonlight-android/tree/e3e6a769ea13e9f255ed3e71566ba92af642a488) | `e3e6a769ea` | 64 | 0 | 0 | 0 | 1 |
| [Thracky/moonlight-qt](https://github.com/Thracky/moonlight-qt/tree/0c1ca149d14fd54f6da9b479408bd7330fd3fff3) | `0c1ca149d1` | 706 | 10 | 0 | 6 | 3 |
| [timminator/Moonlight-Tailored-for-GPU-PV](https://github.com/timminator/Moonlight-Tailored-for-GPU-PV/tree/c2fac3c1e0f93173e70de3f98d4a28989f07a7d2) | `c2fac3c1e0` | 172 | 10 | 0 | 0 | 1 |
| [timshen91/nova](https://github.com/timshen91/nova/tree/b40b279888276efc3ea2194e42fe66cb3e24e400) | `b40b279888` | 1544 | 43 | 0 | 3 | 43 |
| [tomgrice/cloudgamestream-sunshine](https://github.com/tomgrice/cloudgamestream-sunshine/tree/fe0fe3e79853db6e4822814509ed9fbf5c58bdd7) | `fe0fe3e798` | 0 | 0 | 0 | 0 | 0 |
| [TomTomAIbot/polaris](https://github.com/TomTomAIbot/polaris/tree/9a51b7bd2494ffecbcfe7bce48fa942a662a7b16) | `9a51b7bd24` | 858 | 6 | 1 | 4 | 54 |
| [Toukaya/Apollo](https://github.com/Toukaya/Apollo/tree/ccbaaead28ba6ee8a4ccd76989dc8884a90b8a98) | `ccbaaead28` | 213 | 1 | 1 | 3 | 14 |
| [TrueZhuangJia/foundation-sunshine](https://github.com/TrueZhuangJia/foundation-sunshine/tree/35d0c0342db1679113fc347da82a0738f1f889ef) | `35d0c0342d` | 889 | 6 | 5 | 8 | 88 |
| [TrueZhuangJia/moonlight-android-Enhanced-MultiTouch](https://github.com/TrueZhuangJia/moonlight-android-Enhanced-MultiTouch/tree/46ee16b5b9a63b2a20f7b7671338ebad3808005a) | `46ee16b5b9` | 236 | 9 | 0 | 1 | 4 |
| [trungnguyenarts/stream-pro](https://github.com/trungnguyenarts/stream-pro/tree/8e5f073c85ae504222996f6e0b8b40ba355ff389) | `8e5f073c85` | 295 | 9 | 0 | 1 | 4 |
| [TzRay/foundation-sunshine](https://github.com/TzRay/foundation-sunshine/tree/bc70d05a9df3b82d799717616192b3b87e7d569c) | `bc70d05a9d` | 1763 | 21 | 14 | 23 | 192 |
| [UBC-CPEN/moonlight-android](https://github.com/UBC-CPEN/moonlight-android/tree/2b10c8d1b7828b8997a71fafbeedf48cfcd29b02) | `2b10c8d1b7` | 400 | 2 | 0 | 0 | 5 |
| [unjordi/Helios](https://github.com/unjordi/Helios/tree/4408dfa174574a5074460cf4eb4eefbdbaf1d9b6) | `4408dfa174` | 231 | 1 | 1 | 1 | 16 |
| [unjordi/Selene](https://github.com/unjordi/Selene/tree/5526621c13455b11baa85d853b69778ee930528e) | `5526621c13` | 272 | 13 | 0 | 3 | 1 |
| [utkarshdalal/GameAway-moonlight](https://github.com/utkarshdalal/GameAway-moonlight/tree/b1394e867ae885aa5c0083eb124cb6edf32eef58) | `b1394e867a` | 175 | 10 | 0 | 0 | 1 |
| [utkarshdalal/Sunshine-GameAway](https://github.com/utkarshdalal/Sunshine-GameAway/tree/cc0fb9a60f1da48c262079e5555f67a1f8aea9b7) | `cc0fb9a60f` | 195 | 1 | 1 | 3 | 13 |
| [V47VANSH/Sunshine](https://github.com/V47VANSH/Sunshine/tree/2097848d75293d433918376dc960ab3c5dae037b) | `2097848d75` | 212 | 1 | 1 | 1 | 14 |
| [v67771110-cell/polaris](https://github.com/v67771110-cell/polaris/tree/de8d152de13a7351f8e903a3a3d7dd11ac374b9e) | `de8d152de1` | 1296 | 20 | 1 | 5 | 76 |
| [vibesoftwarecoder/ApolloVibe](https://github.com/vibesoftwarecoder/ApolloVibe/tree/fe5b9098dd780729e83f0e05c3c40b897167d851) | `fe5b9098dd` | 235 | 3 | 1 | 3 | 16 |
| [vibesoftwarecoder/MoonlightVibe](https://github.com/vibesoftwarecoder/MoonlightVibe/tree/e0ce7f355efb71094d7e77e5bd00be2ec8f8fd91) | `e0ce7f355e` | 224 | 13 | 0 | 0 | 2 |
| [Viktsolovevwork278/moonlight-android-hevc-fix](https://github.com/Viktsolovevwork278/moonlight-android-hevc-fix/tree/eac0c98326daf6edc6cc7958e9bd1f004291c7fb) | `eac0c98326` | 235 | 9 | 0 | 1 | 4 |
| [vindeckyy/Solar-Flare](https://github.com/vindeckyy/Solar-Flare/tree/262297865fa752ddb633f7e12f9f51062ded5a1e) | `262297865f` | 291 | 1 | 2 | 1 | 24 |
| [vizctas/Jujo.StreamServer](https://github.com/vizctas/Jujo.StreamServer/tree/3c4caa9313c072d88ce6860998f69f9cf5e13eb8) | `3c4caa9313` | 1087 | 11 | 1 | 6 | 166 |
| [WACrown/moonlight-android](https://github.com/WACrown/moonlight-android/tree/b751c3eaa55a325ac004358a9cf700337ee88084) | `b751c3eaa5` | 236 | 8 | 0 | 1 | 4 |
| [waw1w1/sunbeam](https://github.com/waw1w1/sunbeam/tree/ae4528a8e9b8bbae9fb0217086a6c41825e0ccfb) | `ae4528a8e9` | 358 | 2 | 2 | 4 | 19 |
| [winterofhell/polaris](https://github.com/winterofhell/polaris/tree/33009f2117bd46a4204f3202bdb9d0b4e5ae54f3) | `33009f2117` | 1160 | 19 | 1 | 5 | 69 |
| [WonderwerksSoftware/polaris](https://github.com/WonderwerksSoftware/polaris/tree/593754652dae557c3642590be2ffdef6f83b8647) | `593754652d` | 447 | 6 | 1 | 3 | 27 |
| [workhardbekind/Rubylight](https://github.com/workhardbekind/Rubylight/tree/da04a61573fb87acb783d6885ce7cf651c5cc7a3) | `da04a61573` | 5257 | 344 | 117 | 371 | 712 |
| [wuliejin/Apollo](https://github.com/wuliejin/Apollo/tree/4f6974b925d815bca8ea5f20ebd36b309177b468) | `4f6974b925` | 230 | 1 | 1 | 3 | 26 |
| [wuliejin/moonlight-common-c](https://github.com/wuliejin/moonlight-common-c/tree/b71a580158e0ad56f64da10649be757af38d0f0d) | `b71a580158` | 36 | 5 | 4 | 4 | 9 |
| [ZhaoweiTan/moonlight-android](https://github.com/ZhaoweiTan/moonlight-android/tree/b9f8ad9676a81345b8f840b96257e26e6d3553b8) | `b9f8ad9676` | 73 | 2 | 0 | 0 | 0 |
| [zygisk-topjohnu/Sunshine](https://github.com/zygisk-topjohnu/Sunshine/tree/d4048cd9f04eddfe236f25bcb782ce20b44d5148) | `d4048cd9f0` | 135 | 1 | 1 | 2 | 6 |
