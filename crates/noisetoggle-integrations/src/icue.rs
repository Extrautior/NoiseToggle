//! Local Corsair iCUE Automation SDK client.
//!
//! This follows the pinned NoiseToggle implementation of the Qt Remote Objects
//! automation pipe. It does not link to or call the Corsair SDK. Each public
//! operation opens one local named-pipe session, completes the QtRO setup,
//! discovers the broadcast device, and then reads or updates iCUE's saved mode.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const PIPE_PATH: &str = r"\\.\pipe\corsair_automation_sdk";
const OBJECT_NAME: &str = "AutomationSdkIpc";
// This Qt Remote Objects signature identifies the method layout tested with iCUE 5.52.93.
const INTERFACE_SIGNATURE: &str = "120464ba8ff8637340e7291135b2154b1a54f4a6";
const GET_BROADCAST_DEVICES: i32 = 33;
const ACTIVATE_BROADCAST_MODE: i32 = 34;
const DEACTIVATE_BROADCAST_MODE: i32 = 35;
const NOISE_REMOVAL_MODE: i32 = 1;
const INVOKE_META_METHOD: i32 = 0;
const QT_INT: u32 = 2;
const QT_STRING: u32 = 10;
const QT_CUSTOM_TYPE: u32 = 65_536;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_RETRY_INTERVAL: Duration = Duration::from_millis(50);
const PACKET_READ_TIMEOUT: Duration = Duration::from_secs(3);
const MIN_PACKET_LENGTH: i32 = 2;
const MAX_PACKET_LENGTH: i32 = 65_536;
const READBACK_ATTEMPTS: usize = 12;
const READBACK_INTERVAL: Duration = Duration::from_millis(100);

const START_ICUE_MESSAGE: &str = "Start iCUE and make sure its SDK is enabled.";
const INCOMPATIBLE_MESSAGE: &str =
    "This iCUE Automation SDK response is incompatible with NoiseToggle.";
const SETTINGS_UNAVAILABLE_MESSAGE: &str = "iCUE's NVIDIA Broadcast settings are unavailable.";
const SELECT_DENOISER_MESSAGE: &str =
    "Select Noise Removal only in iCUE before switching with NoiseToggle.";
const SETTINGS_UNCHANGED_MESSAGE: &str =
    "iCUE accepted the request, but its noise removal setting did not update.";

/// A stateless client for one iCUE installation.
///
/// The client stores only the roaming AppData root. Every get or set operation
/// establishes its own pipe session, matching the original client lifetime.
#[derive(Debug, Clone)]
pub struct IcueClient {
    settings_path: PathBuf,
}

impl IcueClient {
    /// Creates a client whose config path is
    /// `<roaming_appdata>\Corsair\CUE5\config.cuecfg`.
    pub fn new(roaming_appdata: PathBuf) -> Self {
        Self {
            settings_path: roaming_appdata
                .join("Corsair")
                .join("CUE5")
                .join("config.cuecfg"),
        }
    }

    /// Connects to iCUE, validates the broadcast device, and returns its saved
    /// noise-removal state.
    ///
    /// The returned option mirrors the integration boundary. The pinned source
    /// always returns a value or an error, so successful calls return `Some`.
    pub async fn get_noise_removal_state(&self) -> io::Result<Option<bool>> {
        let mut pipe = connect().await?;
        get_device_id(&mut pipe).await?;
        let settings = read_settings(&self.settings_path).map_err(SettingsError::into_io)?;
        Ok(Some(settings.noise_removal))
    }

    /// Connects to iCUE and enables or disables its NVIDIA noise-removal mode.
    ///
    /// Successful writes are followed by the original twelve 100 ms checks of
    /// the complete saved settings record. Any validation error in that record
    /// is handled as the original `ReadSettings` error rather than an
    /// Enabled-only comparison.
    pub async fn set_noise_removal(&self, enabled: bool) -> io::Result<()> {
        let mut pipe = connect().await?;
        let device_id = get_device_id(&mut pipe).await?;
        let current = read_settings(&self.settings_path).map_err(SettingsError::into_io)?;

        if current.noise_removal == enabled {
            return Ok(());
        }

        // iCUE stores a single mode. Refuse to replace an active echo-removal mode
        // until the combined mode and pre-game restoration can be verified.
        if current.effect_type != "Denoiser" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                SELECT_DENOISER_MESSAGE,
            ));
        }

        let (method, arguments) =
            noise_removal_write_request(enabled, &device_id, current.intensity);

        let mut result = invoke(&mut pipe, method, 2, &arguments).await?;
        validate_noise_removal_result(&mut result)?;

        for attempt in 0..READBACK_ATTEMPTS {
            sleep(READBACK_INTERVAL).await;
            match read_settings(&self.settings_path) {
                Ok(settings) if settings.noise_removal == enabled => return Ok(()),
                Ok(_) => {}
                Err(error) if is_retryable_readback_error(&error, attempt) => {}
                Err(error) => return Err(error.into_io()),
            }
        }

        Err(io::Error::other(SETTINGS_UNCHANGED_MESSAGE))
    }
}

#[derive(Debug)]
struct Settings {
    noise_removal: bool,
    effect_type: String,
    intensity: i32,
}

#[derive(Debug)]
enum SettingsError {
    Io(io::Error),
    Xml(String),
    Invalid(String),
}

impl SettingsError {
    fn into_io(self) -> io::Error {
        match self {
            Self::Io(error) => error,
            Self::Xml(message) => io::Error::new(io::ErrorKind::InvalidData, message),
            Self::Invalid(message) => io::Error::new(io::ErrorKind::InvalidData, message),
        }
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(formatter),
            Self::Xml(message) | Self::Invalid(message) => formatter.write_str(message),
        }
    }
}

fn is_retryable_readback_error(error: &SettingsError, attempt: usize) -> bool {
    attempt + 1 < READBACK_ATTEMPTS && matches!(error, SettingsError::Io(_) | SettingsError::Xml(_))
}

async fn connect() -> io::Result<NamedPipeClient> {
    let opened = timeout(CONNECT_TIMEOUT, async {
        loop {
            match ClientOptions::new().open(PIPE_PATH) {
                Ok(pipe) => return Ok(pipe),
                Err(error) if is_waitable_connect_error(&error) => {
                    sleep(CONNECT_RETRY_INTERVAL).await;
                }
                Err(error) => return Err(error),
            }
        }
    })
    .await;

    let mut pipe = match opened {
        Err(_) => {
            return Err(io::Error::new(io::ErrorKind::TimedOut, START_ICUE_MESSAGE));
        }
        Ok(Err(error)) => return Err(error),
        Ok(Ok(pipe)) => pipe,
    };

    let mut handshake = read_packet(&mut pipe, PacketType::Handshake).await?;
    require(handshake.read_qt_string(false)? == "QtRO 2.0")?;

    let mut objects = read_packet(&mut pipe, PacketType::ObjectList).await?;
    require(objects.read_u32_le()? == 1)?;
    require(objects.read_qt_string(false)? == OBJECT_NAME)?;
    require(objects.read_qt_string(false)? == OBJECT_NAME)?;
    require(objects.read_ascii(false)? == INTERFACE_SIGNATURE)?;

    send_packet(&mut pipe, PacketType::AddObject, add_object_payload()).await?;

    let mut initialization = read_packet(&mut pipe, PacketType::InitializeDynamic).await?;
    require(initialization.read_qt_string(false)? == OBJECT_NAME)?;

    Ok(pipe)
}

fn is_waitable_connect_error(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
        || error.kind() == io::ErrorKind::WouldBlock
        || matches!(error.raw_os_error(), Some(2 | 231))
}

async fn get_device_id(pipe: &mut NamedPipeClient) -> io::Result<String> {
    let mut reply = invoke(pipe, GET_BROADCAST_DEVICES, 1, &[]).await?;
    require(reply.read_variant_type(false)? == QT_CUSTOM_TYPE)?;
    require(reply.read_ascii(false)? == "QRemoteObjectPackets::QSQ_")?;
    require(reply.read_ascii(false)? == "QList<AuSdkNvidiaBroadcastDevice>")?;
    require(reply.read_ascii(false)? == "AuSdkNvidiaBroadcastDevice")?;

    // The Qt sequential container embeds a QDataStream in its default
    // big-endian byte order.
    let device_bytes = reply.read_bytes(false)?;
    parse_device_reply(&device_bytes)
}

async fn invoke(
    pipe: &mut NamedPipeClient,
    method: i32,
    serial: i32,
    arguments: &[InvokeArgument<'_>],
) -> io::Result<PacketReader> {
    send_packet(
        pipe,
        PacketType::Invoke,
        invoke_payload(method, serial, arguments),
    )
    .await?;
    let reply = read_packet(pipe, PacketType::InvokeReply).await?;
    accept_invoke_reply(reply, serial)
}

fn accept_invoke_reply(mut reply: PacketReader, serial: i32) -> io::Result<PacketReader> {
    if reply.read_qt_string(false)? == OBJECT_NAME && reply.read_i32_le()? == serial {
        return Ok(reply);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "iCUE returned an unexpected automation reply.",
    ))
}

#[derive(Debug, Clone, Copy)]
enum InvokeArgument<'a> {
    String(&'a str),
    Int(i32),
}

fn noise_removal_write_request<'a>(
    enabled: bool,
    device_id: &'a str,
    intensity: i32,
) -> (i32, Vec<InvokeArgument<'a>>) {
    if enabled {
        (
            ACTIVATE_BROADCAST_MODE,
            vec![
                InvokeArgument::String(device_id),
                InvokeArgument::Int(NOISE_REMOVAL_MODE),
                InvokeArgument::Int(intensity),
            ],
        )
    } else {
        (
            DEACTIVATE_BROADCAST_MODE,
            vec![InvokeArgument::String(device_id)],
        )
    }
}

fn validate_noise_removal_result(result: &mut PacketReader) -> io::Result<()> {
    require(result.read_variant_type(false)? == QT_INT)?;
    let error = result.read_i32_le()?;
    if error != 0 {
        return Err(io::Error::other(format!(
            "iCUE rejected the noise removal request (SDK error {error})."
        )));
    }
    Ok(())
}

fn add_object_payload() -> Vec<u8> {
    let mut writer = WireWriter::default();
    writer.write_qt_string(OBJECT_NAME);
    writer.write_bool(true);
    writer.finish()
}

fn invoke_payload(method: i32, serial: i32, arguments: &[InvokeArgument<'_>]) -> Vec<u8> {
    let mut writer = WireWriter::default();
    writer.write_qt_string(OBJECT_NAME);
    writer.write_i32_le(INVOKE_META_METHOD);
    writer.write_i32_le(method);
    writer.write_i32_le(arguments.len() as i32);

    for argument in arguments {
        match argument {
            InvokeArgument::String(value) => {
                writer.write_u32_le(QT_STRING);
                writer.write_bool(false);
                writer.write_qt_string(value);
            }
            InvokeArgument::Int(value) => {
                writer.write_u32_le(QT_INT);
                writer.write_bool(false);
                writer.write_i32_le(*value);
            }
        }
    }

    writer.write_i32_le(serial);
    writer.write_i32_le(-1); // This invocation has no property index.
    writer.finish()
}

async fn send_packet(
    pipe: &mut NamedPipeClient,
    packet_type: PacketType,
    payload: Vec<u8>,
) -> io::Result<()> {
    let packet = frame_packet(packet_type, &payload);
    pipe.write_all(&packet).await
}

fn frame_packet(packet_type: PacketType, payload: &[u8]) -> Vec<u8> {
    let declared_length = payload
        .len()
        .checked_add(2)
        .and_then(|length| i32::try_from(length).ok())
        .expect("an outgoing iCUE packet cannot exceed the i32 frame limit");
    let mut packet = Vec::with_capacity(payload.len() + 6);
    packet.extend_from_slice(&declared_length.to_le_bytes());
    packet.extend_from_slice(&(packet_type as u16).to_le_bytes());
    packet.extend_from_slice(payload);
    packet
}

async fn read_packet(pipe: &mut NamedPipeClient, expected: PacketType) -> io::Result<PacketReader> {
    let read = timeout(PACKET_READ_TIMEOUT, async {
        loop {
            let mut header = [0_u8; 4];
            pipe.read_exact(&mut header).await?;
            let length = i32::from_le_bytes(header);
            require((MIN_PACKET_LENGTH..=MAX_PACKET_LENGTH).contains(&length))?;

            let mut payload = vec![0_u8; length as usize];
            pipe.read_exact(&mut payload).await?;
            let packet_type = u16::from_le_bytes([payload[0], payload[1]]);
            if packet_type == expected as u16 {
                return Ok(PacketReader::new(payload[2..].to_vec()));
            }
        }
    })
    .await;

    match read {
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "iCUE did not return the expected automation packet within 3 seconds.",
        )),
        Ok(result) => result,
    }
}

fn parse_device_reply(device_bytes: &[u8]) -> io::Result<String> {
    let mut devices = PacketReader::new(device_bytes.to_vec());
    require(devices.read_ascii(true)? == "AuSdkNvidiaBroadcastDevice")?;
    if devices.read_u32_be()? != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "iCUE must report exactly one NVIDIA Broadcast-compatible audio device.",
        ));
    }

    require(devices.read_variant_type(true)? == QT_STRING)?;
    let device_id = devices.read_qt_string(true)?;
    require(Uuid::parse_str(&device_id).is_ok())?;
    Ok(device_id)
}

fn read_settings(path: &Path) -> Result<Settings, SettingsError> {
    // The original opens the file with read, write and delete sharing. Rust's
    // Windows file opening uses those sharing flags by default.
    let bytes = std::fs::read(path).map_err(SettingsError::Io)?;
    let xml = decode_xml(&bytes)?;
    parse_settings_xml(&xml)
}

fn decode_xml(bytes: &[u8]) -> Result<String, SettingsError> {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16(&bytes[2..], u16::from_le_bytes);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16(&bytes[2..], u16::from_be_bytes);
    }

    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let text = std::str::from_utf8(bytes)
        .map_err(|error| SettingsError::Xml(format!("invalid XML encoding: {error}")))?;
    Ok(text.strip_prefix('\u{FEFF}').unwrap_or(text).to_owned())
}

fn decode_utf16(bytes: &[u8], decode_unit: fn([u8; 2]) -> u16) -> Result<String, SettingsError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(SettingsError::Xml(
            "invalid UTF-16 XML byte length".to_owned(),
        ));
    }
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| decode_unit([chunk[0], chunk[1]]))
        .collect::<Vec<_>>();
    String::from_utf16(&units)
        .map_err(|error| SettingsError::Xml(format!("invalid UTF-16 XML: {error}")))
}

#[derive(Default)]
struct XmlElement {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<XmlNode>,
}

enum XmlNode {
    Element(XmlElement),
    Text(String),
}

impl XmlElement {
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn child_elements(&self, name: &str) -> impl Iterator<Item = &XmlElement> {
        self.children.iter().filter_map(move |child| match child {
            XmlNode::Element(element) if element.name == name => Some(element),
            _ => None,
        })
    }

    fn value(&self) -> String {
        let mut value = String::new();
        self.append_descendant_text(&mut value);
        value
    }

    fn append_descendant_text(&self, value: &mut String) {
        for child in &self.children {
            match child {
                XmlNode::Text(text) => value.push_str(text),
                XmlNode::Element(element) => element.append_descendant_text(value),
            }
        }
    }
}

fn parse_settings_xml(xml: &str) -> Result<Settings, SettingsError> {
    let root = parse_xml_document(xml)?;
    let mut matching_maps = root
        .child_elements("map")
        .filter(|map| map.attribute("name") == Some("NvidiaMaxine"));
    let maxine_map = matching_maps.next();
    if matching_maps.next().is_some() {
        return Err(SettingsError::Invalid(
            "iCUE's NVIDIA Broadcast settings are ambiguous.".to_owned(),
        ));
    }

    let effect_type = maxine_map
        .map(|map| map_value(map, "Type"))
        .transpose()?
        .flatten();
    let enabled = maxine_map
        .map(|map| map_value(map, "Enabled"))
        .transpose()?
        .flatten()
        .as_deref()
        .and_then(parse_dotnet_bool);
    let intensity = maxine_map
        .map(|map| map_value(map, "Intensity"))
        .transpose()?
        .flatten()
        .as_deref()
        .and_then(parse_intensity);

    let (Some(enabled), Some(effect_type), Some(intensity)) = (enabled, effect_type, intensity)
    else {
        return Err(SettingsError::Invalid(
            SETTINGS_UNAVAILABLE_MESSAGE.to_owned(),
        ));
    };

    if enabled && effect_type != "Denoiser" {
        return Err(SettingsError::Invalid(SELECT_DENOISER_MESSAGE.to_owned()));
    }

    Ok(Settings {
        noise_removal: enabled,
        effect_type,
        intensity,
    })
}

fn map_value(map: &XmlElement, name: &str) -> Result<Option<String>, SettingsError> {
    let mut matching_values = map
        .child_elements("value")
        .filter(|value| value.attribute("name") == Some(name));
    let value = matching_values.next();
    if matching_values.next().is_some() {
        return Err(SettingsError::Invalid(
            "iCUE's NVIDIA Broadcast settings are ambiguous.".to_owned(),
        ));
    }
    Ok(value.map(XmlElement::value))
}

fn parse_dotnet_bool(value: &str) -> Option<bool> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

fn parse_intensity(value: &str) -> Option<i32> {
    let value = value.trim().parse::<i32>().ok()?;
    (0..=100).contains(&value).then_some(value)
}

fn parse_xml_document(xml: &str) -> Result<XmlElement, SettingsError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut stack = Vec::new();
    let mut root = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(start)) => {
                if stack.is_empty() && root.is_some() {
                    return Err(SettingsError::Xml("multiple XML root elements".to_owned()));
                }
                stack.push(element_from_start(start)?);
            }
            Ok(Event::End(_)) => {
                let element = stack
                    .pop()
                    .ok_or_else(|| SettingsError::Xml("unexpected XML end tag".to_owned()))?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(XmlNode::Element(element));
                } else if root.replace(element).is_some() {
                    return Err(SettingsError::Xml("multiple XML root elements".to_owned()));
                }
            }
            Ok(Event::Text(text)) => {
                let text = text.xml_content(XmlVersion::Explicit1_0).into_owned();
                append_xml_text(&mut stack, text, root.is_some())?;
            }
            Ok(Event::CData(text)) => {
                let text = text.xml_content(XmlVersion::Explicit1_0).into_owned();
                append_xml_text(&mut stack, text, root.is_some())?;
            }
            Ok(Event::GeneralRef(reference)) => {
                let resolved = if let Some(character) = reference
                    .resolve_char_ref()
                    .map_err(|error| SettingsError::Xml(error.to_string()))?
                {
                    character.to_string()
                } else if let Some(value) =
                    quick_xml::escape::resolve_predefined_entity(reference.as_ref())
                {
                    value.to_owned()
                } else {
                    return Err(SettingsError::Xml(format!(
                        "unsupported XML entity &{};",
                        reference.as_ref()
                    )));
                };
                append_xml_text(&mut stack, resolved, root.is_some())?;
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(SettingsError::Xml(error.to_string())),
        }
    }

    if !stack.is_empty() {
        return Err(SettingsError::Xml("unclosed XML element".to_owned()));
    }
    root.ok_or_else(|| SettingsError::Xml("missing XML root element".to_owned()))
}

fn append_xml_text(
    stack: &mut [XmlElement],
    text: String,
    has_root: bool,
) -> Result<(), SettingsError> {
    if let Some(element) = stack.last_mut() {
        element.children.push(XmlNode::Text(text));
    } else if !has_root && !text.trim().is_empty() {
        return Err(SettingsError::Xml("text outside the XML root".to_owned()));
    }
    Ok(())
}

fn element_from_start(start: BytesStart<'_>) -> Result<XmlElement, SettingsError> {
    let name = start.name().as_ref().to_owned();
    let attributes = start
        .attributes()
        .with_checks(false)
        .map(|attribute| {
            let attribute = attribute.map_err(|error| SettingsError::Xml(error.to_string()))?;
            let key = attribute.key.as_ref().to_owned();
            let value = attribute
                .normalized_value(XmlVersion::Explicit1_0)
                .map_err(|error| SettingsError::Xml(error.to_string()))?
                .into_owned();
            Ok((key, value))
        })
        .collect::<Result<Vec<_>, SettingsError>>()?;

    Ok(XmlElement {
        name,
        attributes,
        children: Vec::new(),
    })
}

#[derive(Debug, Clone, Copy)]
#[repr(u16)]
enum PacketType {
    Handshake = 1,
    InitializeDynamic = 3,
    AddObject = 4,
    Invoke = 6,
    InvokeReply = 7,
    ObjectList = 9,
}

fn require(condition: bool) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            INCOMPATIBLE_MESSAGE,
        ))
    }
}

#[derive(Default)]
struct WireWriter {
    bytes: Vec<u8>,
}

impl WireWriter {
    fn write_bool(&mut self, value: bool) {
        self.bytes.push(u8::from(value));
    }

    fn write_u32_le(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u32_be(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    fn write_i32_le(&mut self, value: i32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_bytes(&mut self, value: &[u8], big_endian: bool) {
        if big_endian {
            self.write_u32_be(value.len() as u32);
        } else {
            self.write_u32_le(value.len() as u32);
        }
        self.bytes.extend_from_slice(value);
    }

    #[cfg(test)]
    fn write_ascii(&mut self, value: &str, big_endian: bool) {
        self.write_bytes(value.as_bytes(), big_endian);
    }

    fn write_qt_string(&mut self, value: &str) {
        let utf16 = value.encode_utf16().collect::<Vec<_>>();
        let mut bytes = Vec::with_capacity(utf16.len() * 2);
        for unit in utf16 {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        self.write_bytes(&bytes, false);
    }

    #[cfg(test)]
    fn write_qt_string_be(&mut self, value: &str) {
        let utf16 = value.encode_utf16().collect::<Vec<_>>();
        let mut bytes = Vec::with_capacity(utf16.len() * 2);
        for unit in utf16 {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        self.write_bytes(&bytes, true);
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg_attr(test, derive(Debug))]
struct PacketReader {
    bytes: Vec<u8>,
    position: usize,
}

impl PacketReader {
    fn new(bytes: Vec<u8>) -> Self {
        Self { bytes, position: 0 }
    }

    fn read_exact<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let end = self.position.checked_add(N).ok_or_else(io_eof)?;
        let bytes = self.bytes.get(self.position..end).ok_or_else(io_eof)?;
        self.position = end;
        Ok(bytes.try_into().expect("the slice length is fixed"))
    }

    fn read_u8(&mut self) -> io::Result<u8> {
        Ok(self.read_exact::<1>()?[0])
    }

    fn read_bool(&mut self) -> io::Result<bool> {
        Ok(self.read_u8()? != 0)
    }

    fn read_u32_le(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.read_exact()?))
    }

    fn read_u32_be(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.read_exact()?))
    }

    fn read_i32_le(&mut self) -> io::Result<i32> {
        Ok(i32::from_le_bytes(self.read_exact()?))
    }

    fn read_bytes(&mut self, big_endian: bool) -> io::Result<Vec<u8>> {
        let length = if big_endian {
            self.read_u32_be()?
        } else {
            self.read_u32_le()?
        } as usize;
        let remaining = self.bytes.len().saturating_sub(self.position);
        require(length <= remaining)?;
        let end = self.position + length;
        let bytes = self.bytes[self.position..end].to_vec();
        self.position = end;
        Ok(bytes)
    }

    fn read_ascii(&mut self, big_endian: bool) -> io::Result<String> {
        let bytes = self.read_bytes(big_endian)?;
        let mut value = bytes
            .into_iter()
            .map(|byte| if byte.is_ascii() { byte as char } else { '?' })
            .collect::<String>();
        while value.ends_with('\0') {
            value.pop();
        }
        Ok(value)
    }

    fn read_qt_string(&mut self, big_endian: bool) -> io::Result<String> {
        let bytes = self.read_bytes(big_endian)?;
        let mut units = Vec::with_capacity(bytes.len() / 2 + 1);
        for chunk in bytes.as_chunks::<2>().0 {
            units.push(if big_endian {
                u16::from_be_bytes([chunk[0], chunk[1]])
            } else {
                u16::from_le_bytes([chunk[0], chunk[1]])
            });
        }
        let mut value = String::from_utf16_lossy(&units);
        if bytes.len() % 2 != 0 {
            value.push('\u{FFFD}');
        }
        Ok(value)
    }

    fn read_variant_type(&mut self, big_endian: bool) -> io::Result<u32> {
        let variant_type = if big_endian {
            self.read_u32_be()?
        } else {
            self.read_u32_le()?
        };
        require(!self.read_bool()?)?;
        Ok(variant_type)
    }
}

fn io_eof() -> io::Error {
    io::Error::from(io::ErrorKind::UnexpectedEof)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE_ID: &str = "4f43b232-df85-47a7-86f8-3b3f00177720";

    #[test]
    fn add_object_packet_matches_the_upstream_wire_layout() {
        let packet = frame_packet(PacketType::AddObject, &add_object_payload());

        assert_eq!(&packet[0..4], &39_i32.to_le_bytes());
        assert_eq!(&packet[4..6], &4_u16.to_le_bytes());
        assert_eq!(&packet[6..10], &32_u32.to_le_bytes());
        assert_eq!(&packet[10..42], &utf16_le(OBJECT_NAME));
        assert_eq!(packet[42], 1);
        assert_eq!(packet.len(), 43);
    }

    #[test]
    fn device_invocation_packet_has_serial_and_property_marker() {
        let payload = invoke_payload(GET_BROADCAST_DEVICES, 1, &[]);
        let packet = frame_packet(PacketType::Invoke, &payload);

        assert_eq!(&packet[0..4], &58_i32.to_le_bytes());
        assert_eq!(&packet[4..6], &6_u16.to_le_bytes());
        assert_eq!(&packet[6..10], &32_u32.to_le_bytes());
        assert_eq!(&packet[10..42], &utf16_le(OBJECT_NAME));
        assert_eq!(&packet[42..46], &0_i32.to_le_bytes());
        assert_eq!(&packet[46..50], &33_i32.to_le_bytes());
        assert_eq!(&packet[50..54], &0_i32.to_le_bytes());
        assert_eq!(&packet[54..58], &1_i32.to_le_bytes());
        assert_eq!(&packet[58..62], &(-1_i32).to_le_bytes());
    }

    #[test]
    fn noise_removal_write_packets_select_activate_and_deactivate_contract() {
        let (method, arguments) = noise_removal_write_request(true, DEVICE_ID, 73);
        let packet = frame_packet(PacketType::Invoke, &invoke_payload(method, 2, &arguments));

        assert_eq!(&packet[0..4], &157_i32.to_le_bytes());
        assert_eq!(&packet[4..6], &6_u16.to_le_bytes());
        assert_eq!(packet.len(), 161);

        let mut reader = PacketReader::new(packet[6..].to_vec());

        assert_eq!(reader.read_qt_string(false).unwrap(), OBJECT_NAME);
        assert_eq!(reader.read_i32_le().unwrap(), 0);
        assert_eq!(reader.read_i32_le().unwrap(), 34);
        assert_eq!(reader.read_i32_le().unwrap(), 3);
        assert_eq!(reader.read_variant_type(false).unwrap(), QT_STRING);
        assert_eq!(reader.read_qt_string(false).unwrap(), DEVICE_ID);
        assert_eq!(reader.read_variant_type(false).unwrap(), QT_INT);
        assert_eq!(reader.read_i32_le().unwrap(), 1);
        assert_eq!(reader.read_variant_type(false).unwrap(), QT_INT);
        assert_eq!(reader.read_i32_le().unwrap(), 73);
        assert_eq!(reader.read_i32_le().unwrap(), 2);
        assert_eq!(reader.read_i32_le().unwrap(), -1);
        assert_eq!(reader.position, reader.bytes.len());

        let (method, arguments) = noise_removal_write_request(false, DEVICE_ID, 73);
        let packet = frame_packet(PacketType::Invoke, &invoke_payload(method, 2, &arguments));

        assert_eq!(&packet[0..4], &139_i32.to_le_bytes());
        assert_eq!(&packet[4..6], &6_u16.to_le_bytes());
        assert_eq!(packet.len(), 143);

        let mut reader = PacketReader::new(packet[6..].to_vec());
        assert_eq!(reader.read_qt_string(false).unwrap(), OBJECT_NAME);
        assert_eq!(reader.read_i32_le().unwrap(), 0);
        assert_eq!(reader.read_i32_le().unwrap(), 35);
        assert_eq!(reader.read_i32_le().unwrap(), 1);
        assert_eq!(reader.read_variant_type(false).unwrap(), QT_STRING);
        assert_eq!(reader.read_qt_string(false).unwrap(), DEVICE_ID);
        assert_eq!(reader.read_i32_le().unwrap(), 2);
        assert_eq!(reader.read_i32_le().unwrap(), -1);
        assert_eq!(reader.position, reader.bytes.len());
    }

    #[test]
    fn noise_removal_write_reply_requires_qt_int_and_zero_sdk_status() {
        let write_result = |variant_type: u32, sdk_status: i32| {
            let mut writer = WireWriter::default();
            writer.write_qt_string(OBJECT_NAME);
            writer.write_i32_le(2);
            writer.write_u32_le(variant_type);
            writer.write_bool(false);
            writer.write_i32_le(sdk_status);

            let mut reply = accept_invoke_reply(PacketReader::new(writer.finish()), 2).unwrap();
            validate_noise_removal_result(&mut reply)
        };

        assert!(write_result(QT_INT, 0).is_ok());
        assert_eq!(
            write_result(QT_INT, 7).unwrap_err().to_string(),
            "iCUE rejected the noise removal request (SDK error 7)."
        );
        assert_eq!(
            write_result(QT_STRING, 0).unwrap_err().to_string(),
            INCOMPATIBLE_MESSAGE
        );
    }

    #[test]
    fn device_reply_uses_big_endian_embedded_qdatastream() {
        let embedded = synthetic_device_list(1, Some(DEVICE_ID));
        let mut reply = WireWriter::default();
        reply.write_u32_le(QT_CUSTOM_TYPE);
        reply.write_bool(false);
        reply.write_ascii("QRemoteObjectPackets::QSQ_", false);
        reply.write_ascii("QList<AuSdkNvidiaBroadcastDevice>", false);
        reply.write_ascii("AuSdkNvidiaBroadcastDevice", false);
        reply.write_bytes(&embedded, false);

        let mut reply = PacketReader::new(reply.finish());
        assert_eq!(reply.read_variant_type(false).unwrap(), QT_CUSTOM_TYPE);
        assert_eq!(
            reply.read_ascii(false).unwrap(),
            "QRemoteObjectPackets::QSQ_"
        );
        assert_eq!(
            reply.read_ascii(false).unwrap(),
            "QList<AuSdkNvidiaBroadcastDevice>"
        );
        assert_eq!(
            reply.read_ascii(false).unwrap(),
            "AuSdkNvidiaBroadcastDevice"
        );
        let device_bytes = reply.read_bytes(false).unwrap();

        assert_eq!(parse_device_reply(&device_bytes).unwrap(), DEVICE_ID);
    }

    #[test]
    fn device_count_and_guid_are_guarded() {
        assert_eq!(
            parse_device_reply(&synthetic_device_list(0, None))
                .unwrap_err()
                .to_string(),
            "iCUE must report exactly one NVIDIA Broadcast-compatible audio device."
        );
        assert_eq!(
            parse_device_reply(&synthetic_device_list(2, Some(DEVICE_ID)))
                .unwrap_err()
                .to_string(),
            "iCUE must report exactly one NVIDIA Broadcast-compatible audio device."
        );
        assert_eq!(
            parse_device_reply(&synthetic_device_list(1, Some("not-a-guid")))
                .unwrap_err()
                .to_string(),
            INCOMPATIBLE_MESSAGE
        );
    }

    #[test]
    fn invoke_reply_requires_object_and_serial() {
        for (name, serial) in [(OBJECT_NAME, 2), ("OtherObject", 1), (OBJECT_NAME, 9)] {
            let mut reply = WireWriter::default();
            reply.write_qt_string(name);
            reply.write_i32_le(serial);
            let error = accept_invoke_reply(PacketReader::new(reply.finish()), 1).unwrap_err();
            assert_eq!(
                error.to_string(),
                "iCUE returned an unexpected automation reply."
            );
        }
    }

    #[test]
    fn packet_bounds_reject_values_outside_upstream_range() {
        assert!(require((MIN_PACKET_LENGTH..=MAX_PACKET_LENGTH).contains(&1)).is_err());
        assert!(require((MIN_PACKET_LENGTH..=MAX_PACKET_LENGTH).contains(&65_537)).is_err());
        assert!(require((MIN_PACKET_LENGTH..=MAX_PACKET_LENGTH).contains(&65_536)).is_ok());
    }

    #[test]
    fn readback_retry_rule_is_limited_to_io_and_xml_for_first_eleven_checks() {
        let io_error = SettingsError::Io(io::Error::from(io::ErrorKind::NotFound));
        let xml_error = SettingsError::Xml("malformed".to_owned());
        let validation_error = SettingsError::Invalid("invalid".to_owned());

        assert!(is_retryable_readback_error(&io_error, 0));
        assert!(is_retryable_readback_error(&xml_error, 10));
        assert!(!is_retryable_readback_error(&io_error, 11));
        assert!(!is_retryable_readback_error(&xml_error, 11));
        assert!(!is_retryable_readback_error(&validation_error, 0));
        assert_eq!(READBACK_ATTEMPTS, 12);
        assert_eq!(READBACK_INTERVAL, Duration::from_millis(100));
    }

    #[test]
    fn xml_reads_reordered_maps_and_alternate_root_names() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
            <Configuration version="1">
              <map name="Other">
                <value name="Enabled">false</value>
              </map>
              <map name="NvidiaMaxine">
                <value name="Intensity">100</value>
                <value name="Enabled">  TrUe  </value>
                <value name="Type">Denoiser</value>
              </map>
            </Configuration>"#;

        let settings = parse_settings_xml(xml).unwrap();
        assert!(settings.noise_removal);
        assert_eq!(settings.effect_type, "Denoiser");
        assert_eq!(settings.intensity, 100);
    }

    #[test]
    fn xml_enforces_denoiser_only_when_enabled() {
        let enabled_echo = settings_xml("true", "Echo", "50");
        assert_eq!(
            parse_settings_xml(&enabled_echo).unwrap_err().to_string(),
            SELECT_DENOISER_MESSAGE
        );

        let disabled_empty_type = settings_xml("false", "", "0");
        let settings = parse_settings_xml(&disabled_empty_type).unwrap();
        assert!(!settings.noise_removal);
        assert_eq!(settings.effect_type, "");
        assert_eq!(settings.intensity, 0);
    }

    #[test]
    fn xml_rejects_missing_and_invalid_values() {
        for intensity in ["-1", "101", "nope", ""] {
            let xml = settings_xml("false", "Denoiser", intensity);
            assert_eq!(
                parse_settings_xml(&xml).unwrap_err().to_string(),
                SETTINGS_UNAVAILABLE_MESSAGE
            );
        }

        for xml in [
            settings_xml("yes", "Denoiser", "50"),
            settings_xml("false", "Denoiser", "50").replace(" name=\"Type\"", ""),
            "<Configuration><map name=\"Other\"/></Configuration>".to_owned(),
        ] {
            assert_eq!(
                parse_settings_xml(&xml).unwrap_err().to_string(),
                SETTINGS_UNAVAILABLE_MESSAGE
            );
        }

        assert!(matches!(
            parse_settings_xml("<Configuration>"),
            Err(SettingsError::Xml(_))
        ));
    }

    #[test]
    fn xml_rejects_duplicate_maxine_maps_and_named_values() {
        let duplicate_map = r#"<Configuration>
            <map name="NvidiaMaxine"><value name="Type">Denoiser</value><value name="Enabled">false</value><value name="Intensity">50</value></map>
            <map name="NvidiaMaxine"><value name="Type">Denoiser</value><value name="Enabled">false</value><value name="Intensity">50</value></map>
        </Configuration>"#;
        assert_eq!(
            parse_settings_xml(duplicate_map).unwrap_err().to_string(),
            "iCUE's NVIDIA Broadcast settings are ambiguous."
        );

        let duplicate_value = r#"<Configuration><map name="NvidiaMaxine">
            <value name="Type">Denoiser</value>
            <value name="Enabled">false</value>
            <value name="Intensity">50</value>
            <value name="Intensity">60</value>
        </map></Configuration>"#;
        assert_eq!(
            parse_settings_xml(duplicate_value).unwrap_err().to_string(),
            "iCUE's NVIDIA Broadcast settings are ambiguous."
        );
    }

    #[test]
    fn xml_supports_cdata_and_predefined_entities() {
        let xml = r#"<Configuration><map name="NvidiaMaxine">
            <value name="Type"><![CDATA[Denoiser]]></value>
            <value name="Enabled">false</value>
            <value name="Intensity"><![CDATA[75]]></value>
            <value name="Ignored">A &amp; B</value>
        </map></Configuration>"#;

        let settings = parse_settings_xml(xml).unwrap();
        assert_eq!(settings.effect_type, "Denoiser");
        assert!(!settings.noise_removal);
        assert_eq!(settings.intensity, 75);
    }

    #[test]
    fn malformed_xml_is_an_xml_error_eligible_for_readback_retry() {
        let error = parse_settings_xml("<Configuration><map name='NvidiaMaxine'>").unwrap_err();
        assert!(matches!(error, SettingsError::Xml(_)));
        assert!(is_retryable_readback_error(&error, 0));
    }

    fn settings_xml(enabled: &str, effect_type: &str, intensity: &str) -> String {
        format!(
            r#"<Configuration><map name="NvidiaMaxine">
                <value name="Type">{effect_type}</value>
                <value name="Enabled">{enabled}</value>
                <value name="Intensity">{intensity}</value>
            </map></Configuration>"#
        )
    }

    fn synthetic_device_list(count: u32, device_id: Option<&str>) -> Vec<u8> {
        let mut devices = WireWriter::default();
        devices.write_ascii("AuSdkNvidiaBroadcastDevice", true);
        devices.write_u32_be(count);
        if let Some(device_id) = device_id {
            devices.write_u32_be(QT_STRING);
            devices.write_bool(false);
            devices.write_qt_string_be(device_id);
        }
        devices.finish()
    }

    fn utf16_le(value: &str) -> Vec<u8> {
        value.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }
}
