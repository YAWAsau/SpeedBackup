package com.xayah.dex;

import java.util.IllformedLocaleException;
import java.util.Locale;

class AppLocale {
    private record State(Locale label, String language) {}
    private static final String SCRIPT_LANGUAGE = catalog(System.getenv("SCRIPT_LANG"));
    private static volatile State current = new State(parse(System.getenv("APP_LABEL_LOCALE")),
            catalog(System.getenv("SPEEDBACKUP_UI_LANGUAGE")));

    static Locale label() { return current.label(); }
    static String language() { return liveLanguage(null); }

    // Keep the daemon's set-locale and /api/language protocol strict. Environment
    // and event fields also carry SCRIPT_LANG codes or Android locale tags.
    static boolean isUiLanguage(String language) {
        return "zh-Hant".equals(language) || "zh-Hans".equals(language)
                || "en".equals(language) || "ru".equals(language) || "id".equals(language)
                || "pt-BR".equals(language) || "es".equals(language) || "ja".equals(language);
    }

    static String catalog(String language) {
        if (language == null || language.isEmpty() || language.length() > 96) return null;
        switch (language) {
            case "zh-Hant": case "TW": return "zh-TW";
            case "zh-Hans": case "CN": return "zh-CN";
            case "EN": return "en";
            case "RU": return "ru";
            case "ID": case "IN": return "id";
            case "PT": return "pt-BR";
            case "ES": return "es";
            case "JA": return "ja";
            case "zh-TW": case "zh-CN": case "en": case "ru":
            case "id": case "pt-BR": case "es": case "ja": return language;
        }
        String tag = language.replace('_', '-').toLowerCase(Locale.ROOT);
        if (tag.equals("tw")) return "zh-TW";
        if (tag.equals("cn")) return "zh-CN";
        if (!tag.matches("[a-z]{2}(-[a-z0-9]{1,8})*")) return null;
        switch (tag.substring(0, 2)) {
            case "zh":
                String[] parts = tag.split("-", 3);
                String part = parts.length > 1 ? parts[1] : "";
                return part.equals("hant") || part.equals("tw") || part.equals("hk") || part.equals("mo")
                        ? "zh-TW" : "zh-CN";
            case "en": return "en";
            case "ru": return "ru";
            case "id": case "in": return "id";
            case "pt": return "pt-BR";
            case "es": return "es";
            case "ja": return "ja";
            default: return null;
        }
    }

    static String resolve(String eventLanguage) {
        String explicit = catalog(eventLanguage);
        return explicit != null ? explicit : liveLanguage(null);
    }

    static String liveLanguage(String boundCatalog) {
        State state = current;
        if (state.language() != null) return state.language();
        if (boundCatalog != null) return boundCatalog;
        if (SCRIPT_LANGUAGE != null) return SCRIPT_LANGUAGE;
        if (state.label() == null) return "zh-TW";
        String system = catalog(state.label().toLanguageTag());
        return system == null ? "en" : system;
    }

    static boolean update(String language, String tag) {
        if (!isUiLanguage(language)
                || tag == null || tag.length() > 96 || !tag.matches("[A-Za-z0-9_-]+")) return false;
        Locale locale;
        try {
            locale = new Locale.Builder().setLanguageTag(tag.replace('_', '-')).build();
        } catch (IllformedLocaleException invalid) {
            return false;
        }
        if (locale.getLanguage().isEmpty()) return false;
        current = new State(locale, catalog(language));
        return true;
    }

    static Locale parse(String value) {
        if (value == null || value.trim().isEmpty()) {
            return null;
        }

        Locale locale = Locale.forLanguageTag(value.trim().replace('_', '-'));
        // Android releases can disagree on the canonical spelling of Indonesian.
        if ("id".equals(locale.getLanguage()) || "in".equals(locale.getLanguage())) return locale;
        for (String language : Locale.getISOLanguages()) {
            if (language.equals(locale.getLanguage())) {
                return locale;
            }
        }
        return null;
    }
}
