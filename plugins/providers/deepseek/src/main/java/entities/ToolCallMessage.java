package entities;

import com.github.zluo01.paloma.proto.v1.ToolCall;
import io.vertx.core.json.Json;
import java.util.Map;
import java.util.logging.Logger;
import tools.jackson.core.JacksonException;
import tools.jackson.core.JsonGenerator;
import tools.jackson.databind.SerializationContext;
import tools.jackson.databind.annotation.JsonSerialize;
import tools.jackson.databind.ser.std.StdSerializer;

@JsonSerialize(using = ToolCallMessage.Serializer.class)
public record ToolCallMessage(
    String id, String name, String arguments, Map<String, String> metaData) implements Message {
  public static ToolCallMessage from(final ToolCall call, final boolean sameProvider) {
    return new ToolCallMessage(
        call.getCallId(),
        call.getName(),
        call.getArguments(),
        sameProvider ? call.getProviderMetaMap() : Map.of());
  }

  static final class Serializer extends StdSerializer<ToolCallMessage> {
    private static final Logger LOGGER = Logger.getLogger(ToolCallMessage.class.getSimpleName());

    Serializer() {
      super(ToolCallMessage.class);
    }

    @Override
    public void serialize(
        final ToolCallMessage value, final JsonGenerator gen, final SerializationContext ctxt)
        throws JacksonException {
      gen.writeStartObject();
      value
          .metaData()
          .forEach((key, json) -> {
            try {
              gen.writePOJOProperty(key, Json.decodeValue(json));
            } catch (Exception e) {
              LOGGER.warning("skipping malformed provider meta entry " + key);
            }
          });

      gen.writeStringProperty("id", value.id());
      gen.writeStringProperty("type", "function");

      gen.writeObjectPropertyStart("function");
      gen.writeStringProperty("name", value.name());
      gen.writeStringProperty("arguments", value.arguments());
      gen.writeEndObject();

      gen.writeEndObject();
    }
  }
}
