# ADR 002 — Daemon and clients

One user-level daemon owns shared state. Terminal and desktop clients communicate with it through a versioned local protocol.
