import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.List;
import org.ofdrw.converter.ConvertHelper;

/** 用法：BatchToPdf 样本目录 输出目录。每个 OFD 转一份 PDF，耗时写到 输出目录/java.tsv。 */
public class BatchToPdf {
    public static void main(String[] args) throws Exception {
        System.setProperty("java.awt.headless", "true");
        Path in = Paths.get(args[0]);
        Path out = Paths.get(args[1]);
        Files.createDirectories(out);
        List<Path> files;
        try (java.util.stream.Stream<Path> s = Files.list(in)) {
            files = s.filter(p -> p.toString().endsWith(".ofd")).sorted().collect(java.util.stream.Collectors.toList());
        }
        try (PrintStream log = new PrintStream(out.resolve("java.tsv").toFile(), "UTF-8")) {
            for (Path file : files) {
                String name = file.getFileName().toString().replaceAll("\\.ofd$", "");
                Path pdf = out.resolve(name + ".pdf");
                long start = System.nanoTime();
                String status = "ok";
                try {
                    ConvertHelper.toPdf(file, pdf);
                } catch (Throwable e) {
                    status = "ERR " + String.valueOf(e.getMessage()).replaceAll("\\s+", " ");
                    Files.deleteIfExists(pdf);
                }
                log.println(name + "\t" + (System.nanoTime() - start) / 1000000 + "\t" + status);
            }
        }
        System.exit(0);
    }
}
