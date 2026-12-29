#Requires -Version 5.1
# Test the installed RDP COM control without connecting or supplying credentials.
$ErrorActionPreference='Stop'
if ($PSEdition -ne 'Desktop' -or [Threading.Thread]::CurrentThread.ApartmentState -ne 'STA') {
    throw 'Use Windows PowerShell 5.1 with -STA.'
}
$root=Split-Path $PSScriptRoot
$errors=$null
$tree=[Management.Automation.Language.Parser]::ParseFile((Join-Path $root 'Start-Multiuser.ps1'),[ref]$null,[ref]$errors)
if ($errors -or 'AutomaticSignInOnly' -notin $tree.ParamBlock.Parameters.Name.VariablePath.UserPath) {
    throw 'Missing automatic-only parameter or launcher syntax error.'
}
$controller = Join-Path $root '..\..\sdk\host-runtime\crates\multiuser\windows\ChildDesktop.cs'
Add-Type -Path $controller -ReferencedAssemblies System.Windows.Forms,System.Drawing
$helper=[Amaterasu.ChildDesktop].Assembly.GetType('Amaterasu.ChildSignIn',$true)
$control=[Activator]::CreateInstance([type]::GetTypeFromCLSID([guid]'8B918B82-7985-4C24-89DF-C33AD2BBFBCD'))
try {
    $helper::RequireAutomatic($control,[Action[int]]{ throw 'Unexpected RDP disconnect' })
    if ($control.Connected -ne 0) { throw 'Unexpected RDP connection' }
    'Passed automatic-only prompt flag readback and disconnect event registration.'
} finally {
    [void][Runtime.InteropServices.Marshal]::ReleaseComObject($control)
}
