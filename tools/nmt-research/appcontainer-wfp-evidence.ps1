# Read-only attribution for the synthetic loopback probe. No firewall or
# audit-policy mutation, no ETW capture, no raw event log upload.
function Test-MoxuLoopbackDrop {
    param(
        [Parameter(Mandatory)][xml]$Events,
        [Parameter(Mandatory)][string]$Address,
        [Parameter(Mandatory)][int]$Port,
        [Parameter(Mandatory)][datetimeoffset]$Since
    )
    $expectedAddress = [Net.IPAddress]::Parse($Address)
    foreach ($type in $Events.SelectNodes("//*[local-name()='type']")) {
        if ($type.InnerText -cnotin @('FWPM_NET_EVENT_TYPE_CLASSIFY_DROP','FWPM_NET_EVENT_TYPE_PUBLIC_CLASSIFY_DROP')) { continue }
        $event = $type.ParentNode
        $header = $event.SelectSingleNode("./*[local-name()='header']")
        if (!$header) { continue }
        $timeNode = $header.SelectSingleNode("./*[local-name()='timeStamp']")
        $stamp = [datetimeoffset]::MinValue
        if (!$timeNode -or ![datetimeoffset]::TryParse($timeNode.InnerText,[ref]$stamp) -or $stamp -lt $Since -or $stamp -gt [datetimeoffset]::UtcNow.AddSeconds(5)) { continue }
        $origin = $event.SelectSingleNode(".//*[local-name()='filterOrigin']")
        $loopback = $event.SelectSingleNode(".//*[local-name()='isLoopback']")
        $filterId = $event.SelectSingleNode(".//*[local-name()='filterId']")
        if (!$origin -or $origin.InnerText -notmatch '^AppContainer\s*Loopback$' -or !$loopback -or $loopback.InnerText -ine 'true' -or !$filterId -or $filterId.InnerText -notmatch '^(0x[0-9a-fA-F]+|[1-9]\d*)$') { continue }
        # The documented netevents XML uses dotted byteArray16 names for
        # IPv6 addresses, not necessarily the native C union member names.
        $local = $header.SelectSingleNode("./*[local-name()='localAddrV4' or local-name()='localAddrV6' or local-name()='localAddrV6.byteArray16']")
        $remote = $header.SelectSingleNode("./*[local-name()='remoteAddrV4' or local-name()='remoteAddrV6' or local-name()='remoteAddrV6.byteArray16']")
        $localIp = $null
        $remoteIp = $null
        if (!$local -or !$remote -or ![Net.IPAddress]::TryParse($local.InnerText,[ref]$localIp) -or ![Net.IPAddress]::TryParse($remote.InnerText,[ref]$remoteIp)) { continue }
        if (!$expectedAddress.Equals($localIp) -or !$expectedAddress.Equals($remoteIp)) { continue }
        $localPort = $header.SelectSingleNode("./*[local-name()='localPort']")
        $remotePort = $header.SelectSingleNode("./*[local-name()='remotePort']")
        $protocol = $header.SelectSingleNode("./*[local-name()='ipProtocol']")
        if (!$protocol -or $protocol.InnerText -ne '6') { continue }
        if ((!$localPort -or $localPort.InnerText -ne [string]$Port) -and (!$remotePort -or $remotePort.InnerText -ne [string]$Port)) { continue }
        # A drop can occur at inbound accept, so its appId may name the
        # listener rather than the child. Correlate the unique ephemeral
        # port, exact pair of loopback addresses, TCP and test time window.
        return $true
    }
    return $false
}

function Assert-MoxuLoopbackDrop {
    param([string]$Address,[int]$Port,[datetimeoffset]$Since,[string]$Root)
    foreach ($portKey in @('localport','remoteport')) {
        $file = Join-Path $Root "wfp-$Port-$portKey.xml"
        try {
            & netsh.exe wfp show netevents "file=$file" protocol=6 "localaddr=$Address" "remoteaddr=$Address" "$portKey=$Port" timewindow=120 | Out-Null
            if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $file -PathType Leaf)) { continue }
            if ((Get-Item -LiteralPath $file).Length -gt 4MB) { throw 'Unexpected WFP event output size' }
            [xml]$events = Get-Content -LiteralPath $file -Raw
            if (Test-MoxuLoopbackDrop -Events $events -Address $Address -Port $Port -Since $Since) { return }
        } finally {
            Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue
        }
    }
    throw "No matching AppContainer loopback drop for synthetic port $Port; timeout remains inconclusive"
}

# Parser self-check: reject wrong port, stale events, generic drop and
# nonloopback events. This synthetic document is not OS evidence.
function Test-MoxuWfpParser {
    $now = [datetimeoffset]::UtcNow
    $xmlText = @"
<netEvents><item><header><timeStamp>$($now.ToString('o'))</timeStamp><ipProtocol>6</ipProtocol><localAddrV4>127.0.0.1</localAddrV4><remoteAddrV4>127.0.0.1</remoteAddrV4><localPort>49152</localPort><remotePort>49153</remotePort></header><type>FWPM_NET_EVENT_TYPE_PUBLIC_CLASSIFY_DROP</type><classifyDrop><filterId>42</filterId><isLoopback>true</isLoopback><filterOrigin>AppContainer Loopback</filterOrigin></classifyDrop></item></netEvents>
"@
    if (!(Test-MoxuLoopbackDrop -Events ([xml]$xmlText) -Address '127.0.0.1' -Port 49152 -Since $now.AddSeconds(-1))) { throw 'WFP parser positive fixture failed' }
    if (Test-MoxuLoopbackDrop -Events ([xml]$xmlText) -Address '127.0.0.1' -Port 49154 -Since $now.AddSeconds(-1)) { throw 'WFP parser accepted wrong port' }
    if (Test-MoxuLoopbackDrop -Events ([xml]$xmlText) -Address '127.0.0.1' -Port 49152 -Since $now.AddSeconds(1)) { throw 'WFP parser accepted stale event' }
    if (Test-MoxuLoopbackDrop -Events ([xml]$xmlText.Replace('AppContainer Loopback','Stealth')) -Address '127.0.0.1' -Port 49152 -Since $now.AddSeconds(-1)) { throw 'WFP parser accepted unrelated filter' }
    if (Test-MoxuLoopbackDrop -Events ([xml]$xmlText.Replace('<isLoopback>true','<isLoopback>false')) -Address '127.0.0.1' -Port 49152 -Since $now.AddSeconds(-1)) { throw 'WFP parser accepted nonloopback event' }
    if (Test-MoxuLoopbackDrop -Events ([xml]$xmlText.Replace('<ipProtocol>6','<ipProtocol>17')) -Address '127.0.0.1' -Port 49152 -Since $now.AddSeconds(-1)) { throw 'WFP parser accepted non-TCP event' }
    $v6 = $xmlText.Replace('localAddrV4','localAddrV6.byteArray16').Replace('remoteAddrV4','remoteAddrV6.byteArray16').Replace('127.0.0.1','::1')
    if (!(Test-MoxuLoopbackDrop -Events ([xml]$v6) -Address '::1' -Port 49152 -Since $now.AddSeconds(-1))) { throw 'WFP IPv6 dotted-field fixture failed' }
    if (!(Test-MoxuLoopbackDrop -Events ([xml]$v6.Replace('::1','0:0:0:0:0:0:0:1')) -Address '::1' -Port 49152 -Since $now.AddSeconds(-1))) { throw 'WFP IPv6 expanded address fixture failed' }
    if (Test-MoxuLoopbackDrop -Events ([xml]$v6) -Address '127.0.0.1' -Port 49152 -Since $now.AddSeconds(-1)) { throw 'WFP parser accepted wrong address family' }
    if (Test-MoxuLoopbackDrop -Events ([xml]$v6.Replace('<remoteAddrV6.byteArray16>::1','<remoteAddrV6.byteArray16>::2')) -Address '::1' -Port 49152 -Since $now.AddSeconds(-1)) { throw 'WFP parser accepted wrong IPv6 peer' }
    'APPCONTAINER_WFP_PARSER_PASS v4=true v6=true'
}
