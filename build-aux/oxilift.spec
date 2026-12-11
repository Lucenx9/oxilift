Name:           oxilift
Version:        %{oxilift_version}
Release:        1
Summary:        Native Linux AppImage manager
License:        GPL-3.0-or-later
URL:            https://github.com/Lucenx9/oxilift
ExclusiveArch:  x86_64
Requires:       gtk4 >= 4.14
Requires:       libadwaita >= 1.5
Requires:       desktop-file-utils
Requires:       shared-mime-info
Requires:       hicolor-icon-theme

# The release pipeline has already built the binary and verified the DwarFS tools.
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _rpmformat 4

%description
Install, integrate, update and remove AppImages without a background daemon.

%install
mkdir -p "%{buildroot}%{_prefix}"
cp -a "%{oxilift_stage}/." "%{buildroot}%{_prefix}/"

%files
%{_bindir}/oxilift
%{_libexecdir}/oxilift/
%{_datadir}/applications/io.github.lucenx9.Oxilift.desktop
%{_datadir}/metainfo/io.github.lucenx9.Oxilift.metainfo.xml
%{_datadir}/icons/hicolor/*/apps/*
%{_datadir}/locale/*/LC_MESSAGES/oxilift.mo
%license %{_datadir}/licenses/oxilift/
