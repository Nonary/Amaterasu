$name = "$($spec.Name)Setup.exe"
$art = @()
if ($spec.Name -eq 'Amaterasu') { $art += "/resource:$root\landscape.jpg,Landscape.jpg" }
Compile ($art + @('/target:winexe','/main:StreamSetup.Program',"/out:$name",'/win32icon:brand.ico',"/win32manifest:$root\setup.manifest",
    "/r:$framework\System.Runtime.Serialization.dll",'/resource:files.sha256,files.sha256','/resource:Payload.msi,Payload.msi',"/resource:$root\mark.png,Mark.png","/resource:$root\Window.xaml,Window.xaml",
    'Product.g.cs', "$root\Program.cs","$root\Evergreen.cs","$root\ReleaseDownload.cs","$root\ReleaseChannel.cs",
        "/r:$framework\System.Windows.Forms.dll","/r:$framework\System.Drawing.dll",
        "$root\..\..\..\sdk\modules\updates\windows\InstallerUpdates.cs","$root\Engine.cs","$root\InstallFolder.cs","$root\Hosting.cs","$root\Recovery.cs","$root\WindowsInstaller.cs","$root\Window.cs"))
