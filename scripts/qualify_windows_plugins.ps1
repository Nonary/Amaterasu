# Run in a fresh PowerShell process with staging and output owned by this account.
# The Desktop mode is unprivileged. Elevated and System explicitly exercise
# full-trust packages. The script never switches accounts or installs services.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Bin,
    [Parameter(Mandatory)][string] $OutputDirectory,
    [Parameter(Mandatory)][ValidateSet('Desktop', 'Elevated', 'System')] [string] $Mode,
    [switch] $Performance,
    [switch] $IsolationOnly,
    # Only for a locally built and reviewed isolated-x264.exe. Runs the
    # reference once outside the sandbox with synthetic images.
    [switch] $CompareTrustedX264,
    # Only for the two locally built and reviewed portable examples.
    # Compares the primary C library with a trusted in-process load.
    [switch] $CompareTrustedSessions
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($Performance -and $IsolationOnly) { throw 'Choose either performance or isolation checks.' }
if (($CompareTrustedX264 -or $CompareTrustedSessions) -and ($Mode -ne 'Desktop' -or $Performance -or $IsolationOnly)) {
    throw 'Trusted comparisons are available only for full Desktop qualification.'
}
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
$admin = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$session = (Get-Process -Id $PID).SessionId
if (-not [Environment]::Is64BitProcess -or
    ($Mode -eq 'Desktop' -and ($admin -or $session -eq 0)) -or
    ($Mode -eq 'Elevated' -and (-not $admin -or $identity.IsSystem)) -or
    ($Mode -eq 'System' -and (-not $identity.IsSystem -or $session -ne 0))) {
    throw "Unexpected process identity or session for $Mode"
}
$Bin = (Resolve-Path -LiteralPath $Bin).Path
$out = (New-Item -ItemType Directory -Path $OutputDirectory).FullName
# The isolation test expects a private file. Program Files, for instance,
# grants all application packages read access by default. Create a private
# scratch directory without touching any existing ACLs.
$scratch = [IO.DirectoryInfo]::new((Join-Path $out 'scratch'))
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetAccessRuleProtection($true, $false)
$owner = if ($admin) { [Security.Principal.SecurityIdentifier]::new('S-1-5-32-544') } else { $identity.User }
foreach ($sid in $owner, [Security.Principal.SecurityIdentifier]::new('S-1-5-18')) {
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        $sid, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
}
if ($PSVersionTable.PSEdition -eq 'Desktop') { $scratch.Create($acl) }
else { [IO.FileSystemAclExtensions]::Create($scratch, $acl) }
$env:TEMP = $env:TMP = $scratch.FullName
if ($Mode -eq 'System') { $env:SystemTemp = $scratch.FullName }
$env:VIBESHINE_TEST_EXPORT_KEYFRAMES = $out
$env:Path = "$Bin;$env:SystemRoot\System32;$env:SystemRoot"
$utf8 = [Text.UTF8Encoding]::new($false)
$records = [Collections.Generic.List[object]]::new()
function Write-Report([string]$State) {
    $metadata = [ordered]@{
        mode = $Mode; session = $session; system = $identity.IsSystem; elevated = $admin
        os = [Environment]::OSVersion.Version.ToString()
        isolation_only = [bool]$IsolationOnly
        trusted_x264_comparison = [bool]$CompareTrustedX264
        trusted_session_comparison = [bool]$CompareTrustedSessions
        state = $State; results = $records.ToArray()
    }
    [IO.File]::WriteAllText((Join-Path $out 'report.json'), ($metadata | ConvertTo-Json -Depth 5), $utf8)
}
function Invoke-Fixture([string]$Label, [string]$Image, [string]$Arguments, [string]$Evidence) {
    $proc = [Diagnostics.Process]::new()
    $proc.StartInfo.FileName = Join-Path $Bin ($Image + '.exe')
    $proc.StartInfo.WorkingDirectory = $Bin
    $proc.StartInfo.UseShellExecute = $false
    $proc.StartInfo.CreateNoWindow = $true
    $proc.StartInfo.RedirectStandardOutput = $true
    $proc.StartInfo.RedirectStandardError = $true
    $proc.StartInfo.Arguments = $Arguments
    $timer = [Diagnostics.Stopwatch]::StartNew()
    try {
        if (-not $proc.Start()) { throw "Could not start $Label" }
        $stdout = $proc.StandardOutput.ReadToEndAsync()
        $stderr = $proc.StandardError.ReadToEndAsync()
        if (-not $proc.WaitForExit(120000)) {
            $proc.Kill()
            throw "Timeout in $Label"
        }
        if (-not $stdout.Wait(5000) -or -not $stderr.Wait(5000)) { throw "Unclosed output for $Label" }
        [IO.File]::WriteAllText((Join-Path $out "$Label.out"), $stdout.Result, $utf8)
        [IO.File]::WriteAllText((Join-Path $out "$Label.err"), $stderr.Result, $utf8)
        $ok = $proc.ExitCode -eq 0 -and $stdout.Result -match $Evidence
        if ($Arguments -match '--test-threads') {
            $ok = $ok -and $stdout.Result -match $passed
            $ok = $ok -and $stdout.Result -match '0 failed; 0 ignored;'
        }
        if ($Label -like 'processing-*') {
            $ok = $ok -and $stdout.Result -match '"debug_assertions":false' -and
                $stdout.Result -match '"backend":"appcontainer"' -and $stdout.Result -match '"active_workers":1[,}]'
        }
        $records.Add([ordered]@{
            test = $Label; passed = $ok; exit_code = $proc.ExitCode; duration_ms = $timer.ElapsedMilliseconds
        })
        Write-Host "$Label $ok"
        Write-Report 'running'
    } finally {
        $proc.Dispose()
    }
}

$env:VIBESHINE_TEST_QUALIFICATION_WORKER = Join-Path $Bin 'qualification_worker.exe'
$env:VIBESHINE_TEST_SESSION_WORKER = Join-Path $Bin 'session_hooks.exe'
$env:VIBESHINE_TEST_PROCESSING_WORKER = Join-Path $Bin 'session_processing.exe'
$env:VIBESHINE_TEST_FRAME_PLAN_WORKER = Join-Path $Bin 'frame_plan.exe'
$env:VIBESHINE_TEST_ENCODER_POLICY = Join-Path $Bin 'encoder_policy.exe'
$env:STREAMING_TEST_HOST_WORKERS = $Bin
$env:VIBESHINE_TEST_PREPARE_WORKER = Join-Path $Bin 'qualification_prepare.exe'
$env:VIBESHINE_TEST_NATIVE_PROVIDER = Join-Path $Bin 'native_provider.exe'
$privileged = $Mode -ne 'Desktop'
if ($privileged -and -not $IsolationOnly) {
    $env:VIBESHINE_TEST_NATIVE_ROOT = '1'
    $env:VIBESHINE_TEST_MIXED_AUTHORITIES = '1'
}
$serial = '--nocapture --test-threads=1'
$ignored = "--ignored $serial"
$passed = 'test result: ok\. [1-9][0-9]* passed; 0 failed'
Write-Report 'running'
try {
    if (-not $Performance -and -not $IsolationOnly) {
        Invoke-Fixture sdk streaming_host_sdk '--skip recording_cost_at_stream_cadence --test-threads=1' $passed
        Invoke-Fixture peers streaming_sandbox "peers:: $serial" 'provisioning_sees_only_the_approved_transport_and_endpoint'
        Invoke-Fixture selectors streaming_security "session::tests:: $serial" 'scopes_intersect_and_missing_identifiers_never_match'
        Invoke-Fixture combinations combinations $serial 'consent_only_applies_to_the_exact_selection_and_never_adds_an_operation'
        Invoke-Fixture interfaces streaming_host_plugins "interfaces:: $serial" $passed
    }
    if (-not $Performance) {
        Invoke-Fixture broker streaming_host_plugins "module::backend::media:: permissions:: $serial" 'retirement_unblocks_tcp_write_without_affecting_another_worker'
        Invoke-Fixture grants permissions '' '(?s)Signed file and network consent, delivery, deployment denial and read-only use passed\..*Named UDP/TCP grants, caller scope, recovery, revocation and AppContainer isolation passed\.'
        Invoke-Fixture launcher streaming_worker_windows "--include-ignored --skip full_trust_worker $serial" 'native_job_inherits_only_selected_pipes_and_cleans_up'
        Invoke-Fixture user worker_isolation '' '(?s)Signed v3 file and network grant sequence and withdrawal passed\..*windows sandbox denied ambient file and network access'
    }
    if (-not $Performance -and -not $IsolationOnly) {
        Invoke-Fixture admin admin_display '' 'Admin display grants, scoped preparation, release'
        Invoke-Fixture session session_worker '' 'Signed session hook passed'
        Invoke-Fixture frame streaming_host_core "signed_frame_plan_requires_specific_authority_on_every_play $ignored" $passed
        Invoke-Fixture clients streaming_host_core "tests::client_protocol::scoped:: $ignored" $passed
        Invoke-Fixture encoder streaming_host_core "signed_encoder_authority_independent_reports_and_live_withdrawal signed_capture_metadata_tracks_only_live_play_source_and_revocation $ignored" 'test result: ok\. 2 passed'
        if ($CompareTrustedSessions) {
            $env:VIBESHINE_TEST_PORTABLE_ADAPTER = Join-Path $Bin 'streaming-session-worker.exe'
            $env:VIBESHINE_TEST_SESSION_C = Join-Path $Bin 'session_plugin.dll'
            $env:VIBESHINE_TEST_SESSION_PEER = Join-Path $Bin 'portable_peer.dll'
            Invoke-Fixture portable streaming_host_core "signed_portable_session_libraries $ignored" 'test result: ok\. 2 passed'
        }
        if ($CompareTrustedX264) {
            $env:VIBESHINE_TEST_X264_WORKER = Join-Path $Bin 'isolated-x264.exe'
            Invoke-Fixture x264 streaming_host_core "signed_cpu_encoder_matches_same_executable_and_rechecks_approval $ignored" 'Signed x264 CPU worker matched the same executable'
        }
        Invoke-Fixture endpoints streaming_host_core "signed_endpoint_plans $ignored" '(?s)(?=.*signed_endpoint_plans_apply_channel_curves_and_withdraw_together)(?=.*signed_endpoint_plans_bind_client_and_seat_at_each_play)'
        Invoke-Fixture controls streaming_host_core "extensions::controls::tests:: launch_plan_ $serial" $passed
        Invoke-Fixture audio streaming_host_audio "opus::tests:: processing::tests:: wasapi::tests::invalid_render_endpoint --include-ignored $serial" '(?s)channel_curve_matches_a_reference_encoder_through_withdrawal.*test result: ok\. 5 passed; 0 failed; 0 ignored'
        if ($privileged) {
            Invoke-Fixture fulltrust streaming_worker_windows "full_trust_worker_rechecks_identity_approval_and_cleanup $ignored" $passed
            Invoke-Fixture native streaming_host_core "signed_native_provider $ignored" 'test result: ok\. 2 passed'
            Invoke-Fixture coexistence mixed_authorities "signed_mixed_authorities $ignored" 'MIXED_TIMINGS '
        } else {
            Invoke-Fixture refused mixed_authorities "regular_account_cannot_approve_root $ignored" $passed
        }
    } elseif ($Performance) {
        for ($i=0; $i -lt 5; $i++) {
            Invoke-Fixture "processing-$i" streaming_host_core "signed_processing_latency $ignored" 'PROCESSING '
            if ($privileged) {
                Invoke-Fixture "mixed-$i" mixed_authorities "signed_mixed_authorities $ignored" 'MIXED_TIMINGS '
            }
            Invoke-Fixture "trace-$i" streaming_host_sdk "recording_cost_at_stream_cadence $ignored" '500 Hz producer:'
            foreach ($j in 0,1,2) {
                $depth = @(0,1,3)[($i+$j)%3]
                Invoke-Fixture "layers-$i-$depth" plugin_baseline "15000 $depth 1000" 'hooks_per_stage,iteration,elapsed_ns'
            }
        }
    }
    if (@($records | Where-Object { -not $_.passed }).Count) { throw 'One or more fixtures failed' }
    Write-Report 'passed'
} catch {
    Write-Report 'failed'
    throw
}
