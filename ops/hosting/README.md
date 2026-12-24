# Статический канал Prokop 3.x

[Build packages](../../.github/workflows/build.yml) формирует стабильный комплект после проверок Rust, сценариев роутера и LuCI. Версия обязана совпадать с `RELEASE_VERSION`. Публикация возможна для стабильного тега или при ручном запуске на `main` с включённым `publish_release`. Для ветки `prokop-3.0-rust` и тестовых тегов действует отдельный [Rust core](../../.github/workflows/rust-core.yml). Его артефакты не публикуются в стабильный канал.

## Файлы одного выпуска

В каталоге `releases/<версия>/` при 26 профилях размещаются 80 файлов.

| Количество | Имя |
|---|---|
| 52 | `prokop-<версия>-<архитектура>-<ipk или apk>.tar.gz` |
| 26 | `prokop-core-<версия>-<архитектура>` |
| 1 | `install.sh` с контрольными суммами всех бинарников |
| 1 | `SHA256SUMS` для остальных 79 файлов |

Список архитектур находится в [rust/targets.txt](../../rust/targets.txt). При отдельной установке генератора положите копию `targets.txt` рядом с ним. Пакетный архив содержит четыре пакета и второй манифест SHA-256.

GitHub Pages и архив статического сайта используют общий [установщик](../../install.sh) в корне канала. При каждом запуске он читает `LATEST` и получает контрольные суммы из `releases/<версия>/SHA256SUMS`. Генератор прописывает в нём выбранный HTTPS-адрес. Внутри `releases/<версия>/` остаётся исходный установщик релиза с фиксированным номером и хешами. Файлы выпусков из `updates/latest.json` и `updates/releases.json` должны оставаться по прежним URL.

## GitHub Pages

[Сборщик](../pages/build-site.py) получает стабильные выпуски 3.x из GitHub Releases, проверяет размеры, контрольные суммы GitHub, внешний манифест и собирает сайт заново. Внутренние манифесты при установке проверяет ядро Rust. По умолчанию включаются до восьми полных выпусков в пределах 900 МБ на файлы релизов. Оставшееся место до [лимита GitHub Pages](https://docs.github.com/en/pages/getting-started-with-github-pages/github-pages-limits) отведено под установщик, каталог и страницу. Если следующая по давности версия не помещается, её архивы остаются в GitHub Releases. Ошибка загрузки или неполный последний выпуск останавливают публикацию. Если у более старой версии неполный или испорченный комплект, сборщик выводит предупреждение и пропускает её.

Для локальной подготовки после появления стабильной 3.x выполните из корня репозитория в Linux с Python 3.11+ и uv следующие команды. Они создают новый каталог без отправки файлов на сервер.

```bash
set -euo pipefail
out=$(mktemp -d)
uv run --no-project python ops/pages/build-site.py \
    --repository Asofwar/prokop --base-url https://asofwar.github.io/prokop \
    --output "$out/site" --limit 8
version=$(cat "$out/site/LATEST")
(cd "$out/site/releases/$version" && sha256sum -c SHA256SUMS)
cmp "$out/site/install.sh" install.sh
jq -e '.format == 3 and (.releases | length > 0)' "$out/site/updates/releases.json"
```

## Собственный сервер

[prepare-release.sh](prepare-release.sh) использует общий [генератор каталога](build-release-catalog.py). Укажите конечный HTTPS-адрес без завершающего слеша и новый выходной каталог. Для проверки отдельной версии без подключения к GitHub предусмотрен `PROKOP_RELEASE_CATALOG_OFFLINE=1`.

```bash
set -euo pipefail
version=$(cat RELEASE_VERSION)
out=$(mktemp -d)
PROKOP_RELEASE_BASE_URL=https://example.org/prokop \
PROKOP_RELEASE_CATALOG_OFFLINE=1 \
    bash ops/hosting/prepare-release.sh "$version" \
    "$PWD/rust/target/openwrt-$version/bundles" "$out"
(cd "$out/prokop/releases/$version" && sha256sum -c SHA256SUMS)
tar -tzf "$out/prokop-timeweb-$version.tar.gz"
```

Архив содержит каталог `prokop/` с текущим выпуском. Загружайте пакеты прежде, чем менять указатели последней версии и каталог. Для индекса предыдущих версий сохраните их на сервере, отключите автономный режим и укажите `PROKOP_RELEASE_REPO`. Развёртывание сайта и [зеркало зависимостей](../mirror/README.md) настраиваются независимо.

Проверки на локальных тестовых данных доступны без публикации.

```bash
bash tests/hosting_release_bundle.sh
bash tests/fork_pages_site.sh
bash tests/fork_pages_workflow.sh
bash tests/latest_installer.sh
```
