# Included by PuTTY's own project() call, through CMAKE_PROJECT_INCLUDE. It leaves the vendored
# sources as they are and renames a few calls in them, so that a forward's host name can be
# looked up away from the engine thread, and key files read there. See forward_lookup.c and
# key_load.c. build.rs checks the objects.
if(CMAKE_VERSION VERSION_LESS 3.19)
  message(FATAL_ERROR "linecon needs CMake 3.19 or newer, this is ${CMAKE_VERSION}")
endif()

set(LINECON_SHIM_DIR "${CMAKE_CURRENT_LIST_DIR}")

function(linecon_rename_calls target source)
  set_property(SOURCE "${CMAKE_SOURCE_DIR}/${source}" TARGET_DIRECTORY ${target}
    APPEND PROPERTY COMPILE_DEFINITIONS ${ARGN})
endfunction()

function(linecon_forward_lookup)
  linecon_rename_calls(sshcommon ssh/portfwd.c
    name_lookup=linecon_pf_lookup new_connection=linecon_pf_connect)
  linecon_rename_calls(network proxy/proxy.c
    sk_namelookup=linecon_lookup_hook)
  linecon_rename_calls(sshclient ssh/ssh.c
    ssh2_userauth_new=linecon_userauth_new ssh1_login_new=linecon_login1_new)
  linecon_rename_calls(sshclient ssh/userauth2-client.c
    key_type=linecon_key_type ppk_loadpub_f=linecon_ppk_loadpub
    ppk_encrypted_f=linecon_ppk_encrypted ppk_load_f=linecon_ppk_load)
  linecon_rename_calls(sshcommon ssh/login1.c
    key_type=linecon_key_type rsa1_loadpub_f=linecon_rsa1_loadpub
    rsa1_encrypted_f=linecon_rsa1_encrypted rsa1_load_f=linecon_rsa1_load)
  if(WIN32)
    linecon_rename_calls(network windows/network.c
      win_strerror=linecon_win_error_text)
  endif()
  # Plink is built to prove that PuTTY links, and has none of the shim.
  target_sources(plink PRIVATE "${LINECON_SHIM_DIR}/forward_lookup_plink.c")
endfunction()

# Once every target exists.
cmake_language(DEFER DIRECTORY "${CMAKE_SOURCE_DIR}" CALL linecon_forward_lookup)
