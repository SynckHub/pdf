; SPDX-License-Identifier: Apache-2.0
; What only the installer of SynckHub PDF has. script/release/setup.iss of the shared code includes it.
[Registry]
; Offered for PDFs, in "Open with" and among the default apps. The person's own
; choice for PDFs stays.
Root: HKCU; Subkey: "Software\Classes\SynckHubPDF.Document"; ValueType: string; ValueData: "PDF document"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SynckHubPDF.Document\DefaultIcon"; ValueType: string; ValueData: "{app}\pdf-reader.exe,0"
Root: HKCU; Subkey: "Software\Classes\SynckHubPDF.Document\shell\open\command"; ValueType: string; ValueData: """{app}\pdf-reader.exe"" ""%1"""
Root: HKCU; Subkey: "Software\Classes\.pdf\OpenWithProgids"; ValueType: string; ValueName: "SynckHubPDF.Document"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\{#Id}\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Reads and changes PDFs"
Root: HKCU; Subkey: "Software\{#Id}\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pdf"; ValueData: "SynckHubPDF.Document"
