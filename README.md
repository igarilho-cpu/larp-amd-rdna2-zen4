# Silicon-Limit (vodka-rdna para Ryzen Zen 4 + Radeon RX 6000)

Versão do [vodka-rdna](https://github.com/VGLALALA/vodka-rdna) ajustada para um PC com **Ryzen 5 7600X e Radeon RX 6650 XT de 8 GB**. É uma camada de compatibilidade que roda no Windows um jogo de Xbox Series, a partir dos arquivos que você fornece.

**Baixar:** [última versão](https://github.com/igarilho-cpu/larp-amd-rdna2-zen4/releases/latest) · **Versão atual:** v5.7.1

> **Aqui não há jogo, código do jogo, arquivos do jogo nem saves.** Você precisa da sua própria cópia. O projeto não tem ligação com a desenvolvedora nem com a distribuidora do jogo.

*English: a fork of vodka-rdna tuned and tested on one PC (Ryzen 5 7600X, RX 6650 XT 8 GB). The release build needs AVX-512 (Zen 4 or Zen 5). For other PCs, or for a guide in English, use the [original project](https://github.com/VGLALALA/vodka-rdna) and its [README](README.vodka-rdna.md).*

## O que você precisa

- **Ryzen 7000 ou 9000.** O `larp.exe` publicado usa AVX-512 e não abre em Ryzen 5000 ou mais antigo, nem na maioria dos Intel.
- **Placa Radeon com ray tracing.** Só foi testado em uma RX 6650 XT, com ReBAR ligado e Windows 11.
- O [Visual C++ da Microsoft](https://aka.ms/vs/17/release/vc_redist.x64.exe).
- A sua cópia do jogo na versão de Xbox Series, já extraída.

## Como usar

1. Baixe o `.zip` da [última versão](https://github.com/igarilho-cpu/larp-amd-rdna2-zen4/releases/latest) e extraia em uma pasta nova.
2. Rode `Baixar-Componentes.cmd`. Ele baixa dos sites oficiais o que não é deste projeto (shaders do VODKA 0.7.0, Direct3D 12, FSR e SDL3) e confere cada arquivo.
3. Opcional: rode `Baixar-FSR4-RX6000.cmd` para ter o FSR 4 na RX 6000. São arquivos da AMD [modificados por terceiros](https://github.com/zgauthier2000/fsr4-shader-performance-overrides).
4. Rode `configure.cmd` e informe a pasta que tem o `game_scarlett_master.exe`.
5. Jogue por um dos quatro atalhos: Series S ou Series X, com ou sem ray tracing.

A primeira abertura compila os shaders e leva uns 15 a 20 minutos. No jogo, `F9` mostra os quadros por segundo e `F10` abre os ajustes.

Se você já tem uma versão anterior, copie por cima só `bin\larp.exe`, `bin\launch.ps1` e `user.env`. Não copie a pasta `data`: a sua tem os seus saves.

## O que mudou em cada versão

| Versão | Principais mudanças |
|---|---|
| **v5.7.1** | Frame generation corrigido: antes ele quase não gerava quadros com os ajustes normais. |
| **v5.7** | Correção para janelas de prédios distantes que piscavam à noite e para trechos de áudio descartados; menos trabalho de CPU na gravação de comandos (VODKA 0.7.5 e larp-amd 4.7.4). |
| **v5.6** | Novos passes no tradutor de shaders para RDNA 2, voltados para cenas noturnas. O ganho à noite ainda não foi medido. |
| **v5.5** | Desliga na RDNA 2 os passes do VODKA 0.7.3 feitos para NVIDIA, que derrubavam o FPS; menos memória de vídeo parada. |
| **v5.4** | Tradutor de shaders do VODKA 0.7.3, escolha entre FSR 4 Full e Lite e base atualizada para o vodka-rdna 1.4.1-pre.2. |
| **v5.3** | Primeira versão publicada aqui sobre o vodka-rdna; correção das bordas coloridas na água. |

### Frame generation na v5.7.1

Medido no PC acima, com o mesmo save, em 1080p:

| Versão | Quadros do jogo por segundo | Quadros na tela por segundo |
|---|---|---|
| v5.7, frame generation 2x | 38,8 | 7,5 |
| v5.7.1, frame generation 2x | 41,8 | 84,8 |

Na v5.7 a câmera ficou quase parada e na v5.7.1 ela andou e girou. Por isso, compare os dois números de cada linha, não o FPS entre as linhas. A correção foi enviada ao projeto original em [VGLALALA/vodka-rdna#178](https://github.com/VGLALALA/vodka-rdna/pull/178).

O frame generation vem desligado. Para usar, ligue no `F10`.

## Problemas conhecidos

- Bordas verticais podem ficar serrilhadas quando a câmera gira, com ou sem frame generation.
- O jogo pode travar por cerca de 2 segundos ao entrar no mundo.

## Compilar

Precisa do Rust (a versão está em `rust-toolchain.toml`), do Visual Studio Build Tools com C++ e Windows SDK e do DXC.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-v54.ps1 -Profile zen4 -Version v5.7.1
```

O resultado sai em `target-znver4\release\vodka.exe` e é publicado com o nome `larp.exe`. Para Ryzen 5000, use `-Profile zen3`. O [README original](README.vodka-rdna.md#build-from-source) explica a compilação genérica e o launcher.

## Licença e créditos

**GPL-3.0-or-later**, como os projetos de origem. Veja [LICENSE](LICENSE).

Quase tudo aqui foi feito por outras pessoas. A base é o [vodka-rdna](https://github.com/VGLALALA/vodka-rdna), de VGLALALA, que adapta para AMD o [VODKA](https://github.com/skuza-oss/vodka), de skuza. Também há partes de [larpcity/larp](https://github.com/larpcity/larp), larp-amd, MiniXS, do trabalho do Edynu para RDNA 2 e do [VIctory](https://github.com/Marvisak/VIctory), de Marvisak, onde tudo começou. A [lista completa de créditos](README.vodka-rdna.md#license-and-credits) está no README original.
