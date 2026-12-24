$name = "$($spec.Name)Setup.exe"
$art = @()
if ($spec.Name -eq 'Amaterasu') { $art += "/resource:$root\landscape.jpg,Landscape.jpg" }
Compile ($art + @('/target:winexe',"/out:$name",'/win32icon:brand.ico',"/win32manifest:$root\setup.manifest",
    "/r:$framework\System.Runtime.Serialization.dll",'/resource:files.sha256,files.sha256','/resource:Payload.msi,Payload.msi',"/resource:$root\mark.png,Mark.png","/resource:$root\Window.xaml,Window.xaml",
    'Product.g.cs',"$root\Program.cs","$root\Engine.cs","$root\Recovery.cs","$root\WindowsInstaller.cs","$root\Window.cs"))
