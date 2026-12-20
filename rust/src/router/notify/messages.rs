use super::*;

pub(super) fn title() -> String {
    let host = read(env_or(
        "PROKOP_NOTIFY_HOSTNAME_FILE",
        "/proc/sys/kernel/hostname",
    ));
    let host = host.trim();
    if (1..=64).contains(&host.len())
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    {
        format!("Prokop · {host}")
    } else {
        "Prokop".into()
    }
}
fn display(s: &str) -> String {
    let mut s = s.replace(|c: char| c.is_ascii_control(), " ");
    if s.len() > 64 {
        s.truncate(s.floor_char_boundary(64));
        s.push('…')
    }
    s
}
fn date(v: u64) -> String {
    output("date", &["-d", &format!("@{v}"), "+%d.%m.%Y"])
        .trim()
        .into()
}
fn bytes(n: u64) -> String {
    let mib = n as f64 / 1048576.;
    if mib >= 1024. {
        format!("{:.1} ГБ", mib / 1024.)
    } else {
        format!("{mib:.0} МБ")
    }
}
pub(super) fn health(router: &Router) -> &'static str {
    let path = env_or("PROKOP_NOTIFY_HEALTH_FILE", "");
    let h = if path.is_empty() {
        capture(&mut router.subcommand("diagnostics/health", &["get"], router.installed()))
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default()
    } else {
        read_json(path)
    };
    if !h.is_object() {
        return "Состояние сейчас: не удалось проверить.";
    }
    if h["guard"]["active"] == true {
        return "Состояние сейчас: Ошибка. Активна защитная блокировка DPI-трафика; на странице «Обзор» Prokop подскажет, как её снять.";
    }
    match h.s("overall").as_str() {
        "ok" | "recovered" => "Состояние сейчас: Норма.",
        "transitioning" => "Состояние сейчас: Prokop применяет изменения.",
        "stopped" => "Состояние сейчас: Prokop остановлен.",
        _ => "Состояние сейчас: Ошибка. Подробности на странице «Обзор».",
    }
}
pub(super) fn render(e: &Value) -> Option<String> {
    let name = display(&e.s("name"));
    let candidate = match display(&e.s("candidate")) {
        s if s.is_empty() => s,
        s => format!(" ({s})"),
    };
    let total = num(&e["total"]);
    let expires = || date(num(&e["expire"]));
    Some(match (e.s("kind").as_str(),e.s("status").as_str()){
        ("reload","failure")=>"⚠️ Перезагрузка Prokop завершилась ошибкой, новые настройки не применены.".into(),
        ("start","failure")=>"⛔ Prokop не запустился.".into(),
        ("restore","recovered")=>"↩️ Восстановить снимок конфигурации не удалось, Prokop вернул прежнюю конфигурацию.".into(),
        ("restore","failure")=>"⛔ Восстановить снимок конфигурации не удалось, и вернуть прежнюю тоже. Нужна проверка.".into(),
        ("autotune_rollback","success") if e["trigger"]=="automatic"=>format!("↩️ Автотюн откатил стратегию DPI: новая стратегия{candidate} не прошла проверку."),
        ("autotune_rollback","failure")=>"⛔ Автотюн не смог откатить стратегию DPI. Нужна проверка.".into(),
        ("autotune_observation","failure")=>format!("⚠️ Наблюдение автотюна закончилось без результата: новая стратегия DPI{candidate} осталась непроверенной."),
        ("node_down",_)=>format!("🔴 Подключение «{name}» не отвечает."),
        ("node_up",_)=>format!("🟢 Подключение «{name}» снова работает."),
        ("service_down",_)=>"⛔ sing-box не отвечает, хотя Prokop запущен: правила с подключениями не работают.".into(),
        ("service_up",_)=>"🟢 sing-box снова отвечает.".into(),
        ("subscription_failed",_)=>{
            let detail=if total>1{format!(" (не удалось: {} из {total})",num(&e["failed"]))}else{String::new()};
            format!("⚠️ Подписка правила «{name}» не обновилась{detail}. Работают узлы из последнего успешного обновления.")
        }
        ("subscription_expiring",_)=>{
            let days=num(&e["days"]);
            let when=if days==0{"сегодня".into()}else{format!("осталось дней: {days}")};
            format!("⏳ Подписка правила «{name}» истекает {} ({when}).",expires())
        }
        ("subscription_expired",_)=>format!("⛔ Подписка правила «{name}» истекла {}.",expires()),
        ("subscription_traffic_low",_)=>format!("⏳ В подписке правила «{name}» осталось {}% трафика ({} из {}).",num(&e["percent"]),bytes(num(&e["remaining"])),bytes(total)),
        ("subscription_traffic_exhausted",_)=>format!("⛔ Трафик подписки правила «{name}» закончился."),
        _=>return None,
    })
}
fn key(e: &Value) -> (String, u64) {
    let kind = e.s("kind");
    let section = e.s("section");
    match kind.as_str() {
        "node_up" | "node_down" => (format!("node:{section}:{kind}"), 60),
        "service_down" | "service_up" => (kind, 60),
        "subscription_failed" => (format!("subfail:{section}"), 21600),
        k if k.starts_with("subscription_") => (
            format!("{k}:{section}:{}:{}", e.s("source"), e.s("mark")),
            2592000,
        ),
        _ => (format!("{kind}:{}", e.s("status")), 300),
    }
}
pub(super) fn compose(router: &Router, c: &Config, s: &mut Value, events: &[Value], t: u64) {
    if let Some(keys) = s["sent_keys"].as_object_mut() {
        keys.retain(|_, v| v.is_array() && t < num(&v[0]).saturating_add(num(&v[1])));
    }
    array(&mut s["sent_times"]).retain(|v| t < num(v).saturating_add(3600));
    let mut lines = Vec::new();
    let (mut urgent, mut rollback) = (false, false);
    for e in events.iter().filter(|e| c.wants(&e.s("category"))) {
        let Some(line) = render(e) else { continue };
        let (key, ttl) = key(e);
        if s["sent_keys"][&key].is_array() {
            continue;
        }
        s["sent_keys"][key] = json!([t, ttl]);
        if !lines.contains(&line) {
            urgent |= line.starts_with('⛔') || line.starts_with('🔴');
            lines.push(line)
        }
        rollback |= e["category"] == "rollback";
    }
    if lines.is_empty() {
        return;
    }
    let dropped = num(&s["dropped"]);
    if s.items("sent_times").len() as u64 >= number_env("PROKOP_NOTIFY_RATE_MAX", 20) {
        s["dropped"] = dropped.saturating_add(lines.len() as u64).into();
        return;
    }
    if rollback {
        lines.push(health(router).into())
    }
    if dropped > 0 {
        lines.push(format!(
            "Пропущено уведомлений из-за ограничения частоты: {dropped}."
        ));
        s["dropped"] = 0.into()
    }
    array(&mut s["sent_times"]).push(t.into());
    let message = json!({"title":title(),"text":lines.join("\n"),"urgent":urgent});
    for channel in c.channels() {
        array(&mut s["outbox"])
            .push(json!({"channel":channel,"message":message,"created":t,"attempts":0}));
    }
}
