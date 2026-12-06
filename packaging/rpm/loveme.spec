Name:           loveme
Version:        0.1.0
Release:        1%{?dist}
Summary:        Terminal companion and user daemon
License:        MIT
Source0:        %{name}-%{version}.tar.gz
BuildRequires:  cargo, rust, gcc, pkgconf-pkg-config, systemd-rpm-macros
Recommends:     libnotify

%description
A terminal companion backed by a user-level daemon.

%prep
%autosetup

%build
cargo build --release --locked -p loveme -p lovemed

%check
cargo test --locked --workspace

%install
install -Dm755 target/release/loveme %{buildroot}%{_bindir}/loveme
install -Dm755 target/release/lovemed %{buildroot}%{_bindir}/lovemed
install -Dm644 packaging/systemd/lovemed.service %{buildroot}%{_userunitdir}/lovemed.service

%files
%license LICENSE
%{_bindir}/loveme
%{_bindir}/lovemed
%{_userunitdir}/lovemed.service
