# Open decisions for the owner (one list)

Status: collected from the design documents on 2026-12-30. **Recorded 2026-12-30 (owner, in chat): "do all above" =
the recommended answer is accepted for every question in this list that has one (items 6 to 27).** Items 1 to 5 are
actions only the owner can take outside the code and stay open. Accepting an answer does not start any work that was
blocked: router writes stay off (items 2, 7 to 9) until the independent review and written authorisation, and no
deletion job is built from the retention draft (item 6) until its periods are written into a design and reviewed.

## Needed to go live (blocks go-live). Items 1 to 5: owner action, still open; item 6: answer recorded
| # | Decision or material | Where it comes from | Recommended |
|---|---|---|---|
| 1 | Safaricom production materials and written approval to activate M-Pesa. Sandbox only until then. | `mpesa-readiness-audit.md` | Provide when ready |
| 2 | Independent security review of the router lab, then written authorisation for any router write. | `router-lab-security-review.md`, `router-controls-build-plan.md` | Keep writes off until both exist |
| 3 | Real SMS provider account and login for OxyWiFi (each ISP brings its own). | `phase-8-sms-receipts-design.md` | OxyWiFi creates its own account |
| 4 | A domain, DNS records (`admin`, `support`, wildcard) and wildcard certificate for per-ISP addresses. | `host-routing.md` | Use one base domain first |
| 5 | Fix the local database connection on your PC (live testing depends on it). | `local-development.md` | Send the output of the three checks I gave |
| 6 | Data retention: periods, whether erased customers keep a stub, backup retention, who may erase. | `data-retention-draft.md` | Keep a stub; backups no longer than live data; owner only, with MFA |

## Router controls (answers needed before the lab)
| # | Question | Recommended |
|---|---|---|
| 7 | First real router: a spare test router or an OxyWiFi router? | Spare one, off the customer network |
| 8 | May a failed router write retry on its own? | No; a person re-runs it |
| 9 | Who may switch writes on for a router? | Owner only, with MFA |
| 10 | Repair hotspot: only add or fix, or also remove Stemic-tagged items? | Only add or fix |
| 11 | Preview token lifetime. | 10 minutes |
| 12 | Change hotspot IP in the busiest hour: warn or block? | Warn |
| 13 | May platform staff run repair or IP change for an ISP? | ISP owner only |
| 14 | Login page: add the ISP logo? | Later; keep the page free of outside loads |

## Support and network behaviour
| # | Question | Recommended |
|---|---|---|
| 15 | SLA targets as written, 24-hour clock in v1. | Yes |
| 16 | Level 2 SMS to one escalation contact, or none in v1. | None in v1 |
| 17 | Escalation only notifies, never reassigns. | Yes |
| 18 | Incident opens after 3 bad reads over 5 minutes, resolves after 2 good ones. | Keep |
| 19 | Count high CPU or memory (85% or more) as an incident. | Yes |
| 20 | Open a ticket automatically on an incident (can be turned off per ISP). | Yes |
| 21 | Incidents are acknowledged only, never closed by hand. | Yes |
| 22 | Go-live checklist: inform only, or also block selling until ready. | Inform only |

## Platform direction (can wait)
| # | Question | Recommended |
|---|---|---|
| 23 | Approve the order in `native-networking-and-performance-roadmap.md`. | Yes |
| 24 | May I add `criterion` as a dev-dependency for benchmarks? | Yes |
| 25 | Is eBPF/XDP a goal this year or only on the list? | Only on the list |
| 26 | What matters most to the first ISPs: fewer outages, fewer abuse problems, or lower cost per customer? | Fewer outages |
| 27 | Load to carry in 12 months (ISPs, customers, hotspot sessions). | Give a rough number |

## Tunnel compatibility
| # | Question | Recommended |
|---|---|---|
| 28 | Add OpenVPN as a second tunnel type for RouterOS 6 routers? It needs a new server, a certificate authority with a private key to guard, and issue/renew/revoke for every router, and it would have to carry the same addressing and revocation as WireGuard. Routers now record the RouterOS major version (staff say it; never read from the router) and RouterOS 6 is refused with a plain message. | No for now. Ask an ISP with RouterOS 6 hardware to upgrade to 7. Revisit only if a real ISP cannot. |

## Parked until after go-live
Platform leads, customer loyalty points and referrals, optional expense reminders on the dashboard.
