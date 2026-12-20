import com.github.zluo01.paloma.proto.v1.ChatRequest;
import com.github.zluo01.paloma.proto.v1.ChatRequestMessage;
import com.github.zluo01.paloma.proto.v1.ConversationItem;
import com.github.zluo01.paloma.proto.v1.ToolDefinition;
import constants.Constants;
import entities.AssistantMessage;
import entities.Message;
import entities.RequestBody;
import entities.ToolCallMessage;
import entities.ToolMessage;
import entities.ToolResultMessage;
import entities.UserPromptMessage;
import helpers.DeepSeekModels;
import java.io.StringWriter;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.TreeMap;
import java.util.logging.Logger;
import javax.xml.stream.XMLOutputFactory;
import javax.xml.stream.XMLStreamException;

final class DeepSeekCodec {
  private static final Logger LOGGER = Logger.getLogger(DeepSeekCodec.class.getSimpleName());

  private static final String ENVIRONMENT_CONTEXT = buildEnvironmentContext();

  private DeepSeekCodec() {}

  static RequestBody buildRequestBody(final ChatRequest request, final DeepSeekModels models) {
    final String modelId = request.getModel();
    final boolean supportImage = models.supportImages(modelId);
    return RequestBody.builder()
        .instruction(request.getInstruction())
        .environmentContext(ENVIRONMENT_CONTEXT)
        .model(modelId)
        .messages(buildRequestMessages(request.getMessagesList(), supportImage))
        .tools(buildTools(request.getToolsList()))
        .reasoningEffort(request.getEffort())
        .build();
  }

  private static List<Message> buildRequestMessages(
      final List<ChatRequestMessage> chatMessages, final boolean supportImage) {
    final List<Message> messages = new ArrayList<>();
    int lastAssistantIndex = -1;
    for (final ChatRequestMessage message : chatMessages) {
      if (!message.hasItem()) {
        continue;
      }
      final var encoded =
          encodeConversationItem(
              message.getItem(),
              supportImage,
              Constants.PROVIDER_ID.equals(message.getProviderId()));
      if (encoded.isPresent()) {
        final var m = encoded.get();

        // tool calls should populate into the latest assistant message as tool_calls
        // if history is prompt then tool call, construct a wrapper assistant message
        if (m instanceof ToolCallMessage toolCallMessage) {
          if (lastAssistantIndex < 0) {
            messages.add(new AssistantMessage("", new ArrayList<>()));
            lastAssistantIndex = messages.size() - 1;
          }
          ((AssistantMessage) messages.get(lastAssistantIndex)).addToolCall(toolCallMessage);
          continue;
        }

        messages.add(m);

        // reset once the group of tool calls are grouped
        lastAssistantIndex = m instanceof AssistantMessage ? messages.size() - 1 : -1;
      }
    }
    return messages;
  }

  private static Optional<Message> encodeConversationItem(
      final ConversationItem item, final boolean supportImage, final boolean sameProvider) {
    return switch (item.getItemCase()) {
      case USER_PROMPT -> Optional.of(UserPromptMessage.from(item.getUserPrompt(), supportImage));
      case MESSAGE -> {
        final var message = AssistantMessage.from(item.getMessage());
        yield message.content().isBlank() ? Optional.empty() : Optional.of(message);
      }
      case TOOL_CALL -> Optional.of(ToolCallMessage.from(item.getToolCall(), sameProvider));
      case TOOL_RESULT -> {
        final var result = item.getToolResult();
        yield Optional.of(new ToolResultMessage(result.getCallId(), result.getOutput()));
      }
      case REASONING, HOSTED_TOOL, UNKNOWN, ITEM_NOT_SET -> Optional.empty();
    };
  }

  private static List<ToolMessage> buildTools(final List<ToolDefinition> toolDefinitions) {
    if (toolDefinitions.isEmpty()) {
      return List.of();
    }
    final List<ToolMessage> tools = new ArrayList<>();
    for (final ToolDefinition tool : toolDefinitions) {
      try {
        tools.add(ToolMessage.from(tool));
      } catch (Exception e) {
        LOGGER.warning("tool " + tool.getName() + " has malformed parameters JSON; skipping tool.");
      }
    }
    return tools;
  }

  private static String buildEnvironmentContext() {
    final var os = System.getProperty("os.name", "unknown").toLowerCase();
    final var envs = new TreeMap<String, String>();
    envs.put("os", os);
    envs.put("os_family", os.contains("windows") ? "windows" : "unix");
    envs.put("arch", System.getProperty("os.arch", "unknown"));
    envs.put("home", System.getProperty("user.home", "unknown"));
    envs.put("shell", System.getenv().getOrDefault("SHELL", "unknown"));
    try {
      final var out = new StringWriter();
      final var writer = XMLOutputFactory.newDefaultFactory().createXMLStreamWriter(out);
      writer.writeStartElement("environment_context");
      for (final var entry : envs.entrySet()) {
        writer.writeStartElement(entry.getKey());
        writer.writeCharacters(entry.getValue());
        writer.writeEndElement();
      }
      writer.writeEndElement();
      writer.close();
      return out.toString();
    } catch (XMLStreamException e) {
      throw new ExceptionInInitializerError(e);
    }
  }
}
