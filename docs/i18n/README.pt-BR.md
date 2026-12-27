# SpeedBackup

[繁體中文](../../README.md) · [简体中文](README.zh-CN.md) · [English](README.en.md) · [Русский](README.ru.md) · [Bahasa Indonesia](README.id.md) · [Português (Brasil)](README.pt-BR.md) · [Español](README.es.md) · [日本語](README.ja.md)

Ferramenta de backup e restauração de apps e dados do Android.

**Android 9+ · arm64 · Root** (Magisk / KernelSU / KernelSU Next / APatch)

[SpeedBackup v1760 APK](https://github.com/YAWAsau/SpeedBackup/releases/download/v1760/SpeedBackup-v1760.apk) · [GitHub Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest) · [Ajude a traduzir (Crowdin)](https://crowdin.com/project/speedbackup)

1. Instale o APK do GitHub Releases, abra o SpeedBackup e conceda acesso root.
2. Na aba de funções, mantenha o indicador de conexão pressionado e selecione armazenamento local, SMB/WebDAV ou uma unidade OTG montada.
3. Escolha apenas o APK ou inclua os dados do app. Para restaurar via OTG, selecione a unidade e use a restauração local.

## Backup, restauração e gerenciamento

Confira o usuário do Android e o destino. Selecione apps, mensagens ou histórico de chamadas. A restauração pode sobrescrever dados. Guarde uma cópia separada e valide o servidor novamente se mudar as credenciais.

**Local de backup e restauração** — A escolha de OTG vale para a sessão atual, inclusive no gerenciamento de backups e nas estatísticas. Use exFAT e mantenha a unidade conectada até o fim. FAT32 permite apenas navegação.

**Backup agendado** — Por padrão, apps que reproduzem áudio são ignorados. O agendamento permite recuperar execuções perdidas e usar Live Updates (Android 16+). Confira o motivo do adiamento no histórico e os itens com falha ou pendentes no resumo. Para incluir o reprodutor no backup, pause a reprodução primeiro. Se a unidade for desconectada, reconecte-a e consulte o registro antes de tentar novamente.

## Oito idiomas e dois estilos de interface

Escolha o idioma e o estilo Miuix ou Material nas configurações. Abra o tema para ajustar cores, contraste e papel de parede. Escolha um fundo estático e desative as cores dinâmicas para definir a cor do tema. O preto puro OLED exige um tema escuro estático. Consulte os serviços em segundo plano e as versões dos componentes na seção Sobre.

## Configurações e diagnóstico

- Recursos → Backup → Fazer backup de apps
- Recursos → Restaurar / Restauração local → Restaurar backup
- Recursos → Gerenciador de backups
- Recursos → Backup agendado → Mostrar Live Updates
- Configurações → Idioma
- Configurações → Tema
- Configurações → Sobre → Serviços em segundo plano
- Configurações → Sobre → Status dos eventos
- Configurações → Sobre → Versões dos componentes integrados

[SMB / WebDAV](../USER_GUIDE.md#remote-auth) · [Wi-Fi / SMS / MMS](../TELEPHONY_WIFI.md#使用) · [AppState](../ARCHITECTURE.md#restore-guards)

[Documentação técnica em chinês tradicional](../USER_GUIDE.md) · [FAQ](../FAQ.md) · [GitHub Issues](https://github.com/YAWAsau/SpeedBackup/issues)

## Colaboradores e licença

[SpeedBackup](../../README.md#鳴謝) · [GNU GPL v3.0](../../LICENSE) · [Samba](../../third_party/samba/README.md) · [GNU tar](../../third_party/gnu-tar/README.md) · [Build](../BUILDING.md) · [v1760](../history/RELEASE_NOTES.md#v1760)
