//! The hotspot login page an ISP's guests see on the router, made from the ISP's branding. Pure text in, text out:
//! this builds the page and sends it nowhere. Putting it on a router is a router write (a file on the router) and
//! stays unbuilt until the independent lab review; see `docs/router-login-page-design.md`.
//!
//! * Every value is checked and HTML-escaped. A value containing `$` is refused, because the router treats `$(...)`
//!   in a login page as its own variables.
//! * The page loads nothing from outside (no images, fonts or scripts from other sites).
//! * It never contains a password, token, key or customer data. The only secrets-like words are form field names.
//! * The design is Stemic's own; it does not copy any other product's page.

use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branding {
    pub name: String,
    /// `#rrggbb`.
    pub accent: String,
    /// One of clean, dark, sunrise, forest, classic.
    pub theme: String,
    pub notice: String,
    pub care_phone: String,
    /// Where guests buy a pass: an https address, or empty for none.
    pub pay_url: String,
    pub trial_enabled: bool,
    pub remember_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PageError {
    #[error("the name must be 1 to 60 plain characters")]
    Name,
    #[error("the accent colour must look like #0f766e")]
    Accent,
    #[error("the theme is not one of the supported themes")]
    Theme,
    #[error("the notice must be at most 280 plain characters")]
    Notice,
    #[error("the phone number must be at most 20 digits, spaces, + or -")]
    Phone,
    #[error("the pay link must be an https address with no spaces or quotes")]
    PayUrl,
    #[error("a value contains a character the router would treat as its own variable")]
    Variable,
}

/// Plain printable text: no control characters, and nothing the router would expand.
fn plain(value: &str, max: usize, min: usize, error: PageError) -> Result<(), PageError> {
    let count = value.chars().count();
    if count < min || count > max || value.chars().any(char::is_control) {
        return Err(error);
    }
    if value.contains('$') {
        return Err(PageError::Variable);
    }
    Ok(())
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Background, text and card colours per theme.
fn palette(theme: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match theme {
        "clean" => ("#f4f6f8", "#16202a", "#ffffff"),
        "dark" => ("#10151b", "#e8edf2", "#1a222b"),
        "sunrise" => ("#fff4e8", "#3a2410", "#ffffff"),
        "forest" => ("#eef5ef", "#16301d", "#ffffff"),
        "classic" => ("#e9ecef", "#212529", "#fdfdfd"),
        _ => return None,
    })
}

pub fn check(b: &Branding) -> Result<(), PageError> {
    plain(&b.name, 60, 1, PageError::Name)?;
    let accent = b.accent.as_bytes();
    if accent.len() != 7 || accent[0] != b'#' || !accent[1..].iter().all(u8::is_ascii_hexdigit) {
        return Err(PageError::Accent);
    }
    palette(&b.theme).ok_or(PageError::Theme)?;
    plain(&b.notice, 280, 0, PageError::Notice)?;
    if b.care_phone.chars().count() > 20
        || !b
            .care_phone
            .chars()
            .all(|c| c.is_ascii_digit() || c == ' ' || c == '+' || c == '-')
    {
        return Err(PageError::Phone);
    }
    if !b.pay_url.is_empty() {
        let ok = b.pay_url.starts_with("https://")
            && b.pay_url.len() <= 200
            && !b.pay_url.chars().any(|c| {
                c.is_whitespace()
                    || c.is_control()
                    || matches!(c, '"' | '\'' | '<' | '>' | '$' | '\\')
            });
        if !ok {
            return Err(PageError::PayUrl);
        }
    }
    Ok(())
}

/// The page, ready to be saved as the router's `login.html`. The `$(...)` words are the router's own variables.
pub fn render(b: &Branding) -> Result<String, PageError> {
    check(b)?;
    let (bg, fg, card) = palette(&b.theme).ok_or(PageError::Theme)?;
    let mut page = String::new();
    let _ = write!(
        page,
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'\">\n\
         <title>{name}</title>\n<style>\n\
         body{{margin:0;font-family:system-ui,sans-serif;background:{bg};color:{fg};display:flex;min-height:100vh;align-items:center;justify-content:center}}\n\
         main{{background:{card};width:min(92vw,380px);padding:24px;border-radius:12px;box-shadow:0 2px 12px rgba(0,0,0,.12)}}\n\
         h1{{margin:0 0 12px;font-size:1.4rem}}\n\
         label{{display:block;margin:12px 0 4px;font-size:.9rem}}\n\
         input{{width:100%;box-sizing:border-box;padding:10px;font-size:1rem;border:1px solid #8a94a0;border-radius:8px}}\n\
         button,.pay{{display:block;width:100%;box-sizing:border-box;margin-top:12px;padding:11px;font-size:1rem;border:0;border-radius:8px;background:{accent};color:#fff;text-align:center;text-decoration:none;cursor:pointer}}\n\
         .alt{{background:transparent;color:{fg};border:1px solid {accent}}}\n\
         .note{{margin:12px 0 0;font-size:.9rem}}.err{{color:#b3261e;font-weight:600}}\n\
         </style></head><body><main>\n<h1>{name}</h1>\n",
        name = escape(&b.name),
        accent = b.accent,
    );
    // The router fills `$(error)` when a login fails.
    page.push_str("$(if error)<p class=\"err\" role=\"alert\">$(error)</p>$(endif)\n");
    // One box: the pass code is both the user name and the password, as the voucher login expects.
    page.push_str(
        "<form name=\"login\" action=\"$(link-login-only)\" method=\"post\">\n\
         <input type=\"hidden\" name=\"dst\" value=\"$(link-orig)\">\n\
         <input type=\"hidden\" name=\"popup\" value=\"true\">\n\
         <input type=\"hidden\" name=\"password\" value=\"\">\n\
         <label for=\"code\">Pass code</label>\n\
         <input id=\"code\" name=\"username\" autocomplete=\"off\" autocapitalize=\"characters\" required>\n\
         <button type=\"submit\">Connect</button>\n</form>\n\
         <script>document.login.onsubmit=function(){document.login.password.value=document.login.username.value};</script>\n",
    );
    if b.trial_enabled {
        page.push_str(
            "<form action=\"$(link-login-only)\" method=\"post\">\n\
             <input type=\"hidden\" name=\"dst\" value=\"$(link-orig)\">\n\
             <input type=\"hidden\" name=\"username\" value=\"trial\">\n\
             <input type=\"hidden\" name=\"password\" value=\"trial\">\n\
             <button class=\"alt\" type=\"submit\">Try free</button>\n</form>\n",
        );
    }
    if b.remember_enabled {
        // The device's own address, which the router fills in, as the remembered-device login expects.
        page.push_str(
            "<form action=\"$(link-login-only)\" method=\"post\">\n\
             <input type=\"hidden\" name=\"dst\" value=\"$(link-orig)\">\n\
             <input type=\"hidden\" name=\"username\" value=\"$(mac)\">\n\
             <input type=\"hidden\" name=\"password\" value=\"\">\n\
             <button class=\"alt\" type=\"submit\">Reconnect this device</button>\n</form>\n",
        );
    }
    if !b.pay_url.is_empty() {
        let _ = writeln!(
            page,
            "<a class=\"pay\" href=\"{}\">Buy a pass</a>",
            escape(&b.pay_url)
        );
    }
    if !b.notice.is_empty() {
        let _ = writeln!(page, "<p class=\"note\">{}</p>", escape(&b.notice));
    }
    if !b.care_phone.is_empty() {
        let _ = writeln!(
            page,
            "<p class=\"note\">Need help? Call {}</p>",
            escape(&b.care_phone)
        );
    }
    page.push_str("</main></body></html>\n");
    Ok(page)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn branding() -> Branding {
        Branding {
            name: "OxyWiFi".into(),
            accent: "#0f766e".into(),
            theme: "clean".into(),
            notice: "Be kind to the network.".into(),
            care_phone: "0725 622 461".into(),
            pay_url: "https://oxywifi.example/portal/oxywifi".into(),
            trial_enabled: true,
            remember_enabled: true,
        }
    }

    #[test]
    fn the_page_posts_to_the_router_and_has_each_enabled_option() {
        let page = render(&branding()).unwrap();
        assert!(page.contains("action=\"$(link-login-only)\""));
        assert!(page.contains("value=\"trial\""));
        assert!(page.contains("value=\"$(mac)\""));
        assert!(page.contains("Buy a pass") && page.contains("OxyWiFi"));
        let bare = render(&Branding {
            trial_enabled: false,
            remember_enabled: false,
            pay_url: String::new(),
            notice: String::new(),
            care_phone: String::new(),
            ..branding()
        })
        .unwrap();
        assert!(
            !bare.contains("trial") && !bare.contains("$(mac)") && !bare.contains("Buy a pass")
        );
    }

    #[test]
    fn text_is_escaped_so_a_name_cannot_inject_markup() {
        let page = render(&Branding {
            name: "<script>alert(1)</script> & \"Co\"".into(),
            notice: "<img src=x onerror=alert(1)>".into(),
            ..branding()
        })
        .unwrap();
        assert!(!page.contains("<script>alert"));
        assert!(!page.contains("<img"));
        assert!(
            page.contains("&lt;script&gt;")
                && page.contains("&amp;")
                && page.contains("&quot;Co&quot;")
        );
    }

    #[test]
    fn nothing_the_router_would_expand_gets_through() {
        for bad in ["$(password)", "cost $5", "$"] {
            assert_eq!(
                render(&Branding {
                    name: bad.into(),
                    ..branding()
                }),
                Err(PageError::Variable)
            );
            assert_eq!(
                render(&Branding {
                    notice: bad.into(),
                    ..branding()
                }),
                Err(PageError::Variable)
            );
        }
        assert_eq!(
            render(&Branding {
                pay_url: "https://x.example/$(mac)".into(),
                ..branding()
            }),
            Err(PageError::PayUrl)
        );
    }

    #[test]
    fn bad_values_are_refused() {
        let cases = [
            (
                Branding {
                    name: String::new(),
                    ..branding()
                },
                PageError::Name,
            ),
            (
                Branding {
                    name: "x".repeat(61),
                    ..branding()
                },
                PageError::Name,
            ),
            (
                Branding {
                    name: "a\nb".into(),
                    ..branding()
                },
                PageError::Name,
            ),
            (
                Branding {
                    accent: "red".into(),
                    ..branding()
                },
                PageError::Accent,
            ),
            (
                Branding {
                    accent: "#12345g".into(),
                    ..branding()
                },
                PageError::Accent,
            ),
            (
                Branding {
                    theme: "neon".into(),
                    ..branding()
                },
                PageError::Theme,
            ),
            (
                Branding {
                    notice: "x".repeat(281),
                    ..branding()
                },
                PageError::Notice,
            ),
            (
                Branding {
                    care_phone: "call me".into(),
                    ..branding()
                },
                PageError::Phone,
            ),
            (
                Branding {
                    pay_url: "http://insecure.example".into(),
                    ..branding()
                },
                PageError::PayUrl,
            ),
            (
                Branding {
                    pay_url: "https://a b.example".into(),
                    ..branding()
                },
                PageError::PayUrl,
            ),
            (
                Branding {
                    pay_url: "https://a.example/\"x".into(),
                    ..branding()
                },
                PageError::PayUrl,
            ),
        ];
        for (b, e) in cases {
            assert_eq!(render(&b), Err(e));
        }
    }

    #[test]
    fn the_page_loads_nothing_from_outside_and_holds_no_secret() {
        let page = render(&branding()).unwrap();
        assert!(!page.contains("src="), "no external images or scripts");
        assert!(!page.contains("<link") && !page.contains("@import") && !page.contains("url("));
        assert!(page.contains("default-src 'none'"));
        for word in ["token", "secret", "api_key", "bearer"] {
            assert!(
                !page.to_lowercase().contains(&word.to_lowercase()),
                "{word}"
            );
        }
    }

    #[test]
    fn every_theme_renders_and_the_output_is_stable() {
        for theme in ["clean", "dark", "sunrise", "forest", "classic"] {
            let b = Branding {
                theme: theme.into(),
                ..branding()
            };
            assert_eq!(render(&b).unwrap(), render(&b).unwrap());
        }
    }
}
